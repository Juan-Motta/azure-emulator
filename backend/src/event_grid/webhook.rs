//! One independent, ordered delivery cursor per local subscription.
use crate::config_tls::unique;
use crate::{blob, store};
use axum::{
    body::{Body, Bytes, to_bytes},
    http::{Request, StatusCode, Uri},
};
use futures_util::{TryStreamExt, future::join_all};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{SqliteConnection, SqlitePool};
use std::{io, net::Ipv4Addr, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    sync::watch,
    time::{Instant, sleep, timeout},
};
use tokio_rustls::{
    TlsConnector,
    rustls::{
        ClientConfig, RootCertStore,
        pki_types::{CertificateDer, ServerName, pem::PemObject},
    },
};
use uuid::Uuid;

const ORIGIN: &str = "eventgrid.azure.net";
const MAX_HOOKS: usize = 64;
const MAX_ATTEMPTS: u32 = 4;
const VALIDATION_TTL: Duration = Duration::from_secs(5);

#[derive(Default, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Filter {
    included_event_types: Vec<String>,
    subject_begins_with: String,
    subject_ends_with: String,
    is_subject_case_sensitive: bool,
}

impl Filter {
    fn matches(&self, kind: &str, subject: &str) -> bool {
        if !self.included_event_types.is_empty()
            && !self
                .included_event_types
                .iter()
                .any(|t| t == "*" || t.eq_ignore_ascii_case(kind))
        {
            return false;
        }
        let prefix = &self.subject_begins_with;
        let suffix = &self.subject_ends_with;
        if self.is_subject_case_sensitive {
            return subject.starts_with(prefix) && subject.ends_with(suffix);
        }
        subject
            .get(..prefix.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
            && subject
                .get(subject.len().saturating_sub(suffix.len())..)
                .is_some_and(|s| s.eq_ignore_ascii_case(suffix))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Definition {
    name: String,
    endpoint: String,
    #[serde(default)]
    filter: Filter,
    #[serde(rename = "deadLetterContainer")]
    dead_letter_container: Option<String>,
}

impl Definition {
    pub(super) async fn create(self, db: &mut SqliteConnection, topic: &str) -> crate::Result<()> {
        let name = self.name.to_ascii_lowercase();
        if !(3..=64).contains(&name.len())
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err("invalid Event Grid subscription name".into());
        }
        if self
            .filter
            .included_event_types
            .iter()
            .any(|t| t.trim().is_empty())
        {
            return Err("invalid Event Grid event type filter".into());
        }
        // Existing subscriptions must let Blob start so a removed DLQ can be restored.
        if let Some(container) = &self.dead_letter_container
            && sqlx::query(
                "SELECT 1 FROM containers WHERE name=?
                 UNION ALL SELECT 1 FROM event_grid_subscriptions WHERE topic=? AND name=?",
            )
            .bind(container)
            .bind(topic)
            .bind(&name)
            .fetch_optional(&mut *db)
            .await?
            .is_none()
        {
            return Err("missing Event Grid dead-letter container".into());
        }
        let filter = if self.filter == Filter::default() {
            "{}".to_owned()
        } else {
            serde_json::to_string(&self.filter)?
        };
        // A new subscription starts at the tail. Reapplying it never moves its cursor.
        let result = sqlx::query(
            "INSERT INTO event_grid_subscriptions(topic,name,endpoint,filter,dead_letter_container,cursor)
             VALUES (?1,?2,?3,?4,?5,COALESCE((SELECT MAX(sequence) FROM event_grid_events WHERE topic=?1),0))
             ON CONFLICT(topic,name) DO UPDATE SET endpoint=excluded.endpoint
             WHERE endpoint=excluded.endpoint AND filter=excluded.filter
               AND dead_letter_container IS excluded.dead_letter_container",
        ).bind(topic).bind(name).bind(self.endpoint).bind(filter).bind(self.dead_letter_container).execute(db).await?;
        if result.rows_affected() == 0 {
            return Err("conflicting Event Grid subscription definition".into());
        }
        Ok(())
    }
}

pub struct Hook {
    topic: String,
    name: String,
    cloud: bool,
    cursor: i64,
    filter: Filter,
    dead_letter_container: Option<String>,
    uri: Uri,
    port: u16,
    tls: Option<TlsConnector>,
}

pub(super) async fn load(db: &mut SqliteConnection, ca: Option<&Path>) -> crate::Result<Vec<Hook>> {
    let tls = if let Some(path) = ca {
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from_pem_file(path)?)?;
        let config = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        Some(TlsConnector::from(Arc::new(config)))
    } else {
        None
    };
    let rows = sqlx::query_as::<_, (String, String, bool, i64, String, String, Option<String>)>(
        "SELECT s.topic,s.name,t.cloud,s.cursor,s.endpoint,s.filter,s.dead_letter_container FROM event_grid_subscriptions s
         JOIN event_grid_topics t ON t.name=s.topic LIMIT ?",
    )
    .bind((MAX_HOOKS + 1) as i64)
    .fetch_all(db)
    .await?;
    if rows.len() > MAX_HOOKS {
        return Err("at most 64 local Event Grid subscriptions are supported".into());
    }
    let mut hooks = Vec::new();
    for (topic, name, cloud, cursor, endpoint, filter, dead_letter_container) in rows {
        let invalid = "expected a loopback webhook URL with explicit port";
        let uri: Uri = endpoint.parse().map_err(|_| invalid)?;
        let port = uri.port_u16().filter(|p| *p != 0).ok_or(invalid)?;
        if uri.authority().map(|a| a.as_str()) != Some(format!("127.0.0.1:{port}").as_str())
            || endpoint.contains('#')
        {
            return Err(invalid.into());
        }
        let tls = match uri.scheme_str() {
            Some("http") => None,
            Some("https") => Some(
                tls.clone()
                    .ok_or("HTTPS webhooks require --event-grid-webhook-ca")?,
            ),
            _ => return Err(invalid.into()),
        };
        hooks.push(Hook {
            topic,
            name,
            cloud,
            cursor,
            filter: serde_json::from_str(&filter)?,
            dead_letter_container,
            uri,
            port,
            tls,
        });
    }
    Ok(hooks)
}

pub async fn deliver(
    hooks: Vec<Hook>,
    db: SqlitePool,
    changes: watch::Receiver<()>,
) -> io::Result<()> {
    join_all(hooks.into_iter().map(|hook| hook.run(&db, changes.clone()))).await;
    Ok(())
}

// Storage failures pause only the affected subscription. Never hold a connection while sleeping.
async fn retry_sql<T>(mut operation: impl AsyncFnMut() -> sqlx::Result<T>) -> T {
    let mut delay = 1;
    loop {
        match operation().await {
            Ok(value) => return value,
            Err(_) => {
                eprintln!(
                    "Event Grid: subscription database operation failed; retrying in {delay}s"
                );
                sleep(Duration::from_secs(delay)).await;
                delay = (delay * 2).min(30);
            }
        }
    }
}

impl Hook {
    fn topic_id(&self) -> String {
        format!(
            "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/local/providers/Microsoft.EventGrid/topics/{}",
            self.topic
        )
    }

    async fn validate(&self) -> Instant {
        let mut delay = 1;
        while !self.send(None, 0).await.is_some_and(|s| s.is_success()) {
            sleep(Duration::from_secs(delay)).await;
            delay = (delay * 2).min(30);
        }
        Instant::now()
    }

    // Read only routing attributes. Drop the stream before any HTTP or checkpoint work:
    // the pool has one connection shared with publishers and other subscriptions.
    async fn scan(&self, db: &SqlitePool) -> sqlx::Result<Vec<(i64, bool)>> {
        let mut rows = sqlx::query_as::<_, (i64, String, Option<String>)>(
            "SELECT sequence, json_extract(body, ?), json_extract(body, '$.subject')
             FROM event_grid_events WHERE topic=? AND sequence>? ORDER BY sequence LIMIT 64",
        )
        .bind(if self.cloud { "$.type" } else { "$.eventType" })
        .bind(&self.topic)
        .bind(self.cursor)
        .fetch(db);
        let mut batch = Vec::new();
        while let Some((sequence, kind, subject)) = rows.try_next().await? {
            let matched = self
                .filter
                .matches(&kind, subject.as_deref().unwrap_or_default());
            // Collapse each contiguous run of misses, never crossing a pending match.
            if !matched && let Some((last, false)) = batch.last_mut() {
                *last = sequence;
            } else {
                batch.push((sequence, matched));
            }
        }
        Ok(batch)
    }

    async fn read(
        &self,
        db: &SqlitePool,
        topic_id: &str,
        sequence: Option<i64>,
    ) -> sqlx::Result<Option<(i64, String)>> {
        sqlx::query_as(
            "SELECT sequence, CASE WHEN ? THEN body ELSE
                json_array(json_insert(body, '$.topic', ?, '$.metadataVersion', '1', '$.dataVersion', ''))
             END FROM event_grid_events WHERE sequence=COALESCE(?, (
                SELECT sequence FROM event_grid_events WHERE topic=? AND sequence>? ORDER BY sequence LIMIT 1
             ))",
        ).bind(self.cloud).bind(topic_id).bind(sequence).bind(&self.topic).bind(self.cursor)
        .fetch_optional(db).await
    }

    async fn run(mut self, db: &SqlitePool, mut changes: watch::Receiver<()>) {
        let topic_id = self.topic_id();
        let mut validated = Some(self.validate().await);
        let filtered = self.filter != Filter::default();
        loop {
            if filtered {
                let batch = retry_sql(async || self.scan(db).await).await;
                if !batch.is_empty() {
                    for (sequence, matched) in batch {
                        if !matched {
                            self.advance(db, sequence).await;
                            continue;
                        }
                        let (_, body) = retry_sql(async || {
                            self.read(db, &topic_id, Some(sequence))
                                .await?
                                .ok_or(sqlx::Error::RowNotFound)
                        })
                        .await;
                        self.notify(db, sequence, body, &mut validated).await;
                    }
                    continue;
                }
            } else if let Some((sequence, body)) =
                retry_sql(async || self.read(db, &topic_id, None).await).await
            {
                self.notify(db, sequence, body, &mut validated).await;
                continue;
            }
            // A publisher can disconnect between SQLite commit and notification.
            if matches!(
                timeout(Duration::from_secs(30), changes.changed()).await,
                Ok(Err(_))
            ) {
                return;
            }
        }
    }

    async fn notify(
        &mut self,
        db: &SqlitePool,
        sequence: i64,
        body: String,
        validated: &mut Option<Instant>,
    ) {
        if validated.is_none_or(|at| at.elapsed() >= VALIDATION_TTL) {
            *validated = Some(self.validate().await);
        }
        let body = Bytes::from(body);
        let mut attempts = 0;
        let mut status = None;
        for slot in 0..MAX_ATTEMPTS {
            if slot > 0 {
                sleep(Duration::from_secs(1 << (slot - 1))).await;
                // Revalidation consumes a retry slot, never a notification count.
                if validated.is_none_or(|at| at.elapsed() >= VALIDATION_TTL) {
                    if !self.send(None, 0).await.is_some_and(|s| s.is_success()) {
                        *validated = None;
                        continue;
                    }
                    *validated = Some(Instant::now());
                }
            }
            attempts += 1;
            status = self.send(Some(body.clone()), attempts).await;
            match status.map(|s| s.as_u16()) {
                Some(200..=299) => return self.advance(db, sequence).await,
                Some(400 | 401 | 403 | 413) => break,
                None => *validated = None,
                _ => (),
            }
        }
        self.failed(db, sequence, attempts, status).await;
    }

    async fn advance(&mut self, db: &SqlitePool, sequence: i64) {
        retry_sql(async || self.checkpoint(db, sequence).await).await;
        self.cursor = sequence;
    }

    async fn failed(
        &mut self,
        db: &SqlitePool,
        sequence: i64,
        attempt: u32,
        status: Option<StatusCode>,
    ) {
        if let Some(container) = &self.dead_letter_container {
            // Retry only storage, not the completed HTTP request.
            retry_sql(async || {
                self.dead_letter(db, container, sequence, attempt, status)
                    .await
            })
            .await;
            self.cursor = sequence;
        } else {
            self.discard(sequence, status);
            self.advance(db, sequence).await;
        }
    }

    async fn checkpoint<'a>(
        &self,
        db: impl sqlx::SqliteExecutor<'a>,
        sequence: i64,
    ) -> sqlx::Result<bool> {
        let result = sqlx::query(
            "UPDATE event_grid_subscriptions SET cursor=? WHERE topic=? AND name=? AND cursor<?",
        )
        .bind(sequence)
        .bind(&self.topic)
        .bind(&self.name)
        .bind(sequence)
        .execute(db)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn dead_letter(
        &self,
        db: &SqlitePool,
        container: &str,
        sequence: i64,
        attempts: u32,
        status: Option<StatusCode>,
    ) -> sqlx::Result<()> {
        let (reason, outcome) = match status.map(|s| s.as_u16()) {
            Some(400) => ("NonRetryableError", "BadRequest"),
            Some(401) => ("NonRetryableError", "Unauthorized"),
            Some(403) => ("NonRetryableError", "Forbidden"),
            Some(413) => ("NonRetryableError", "PayloadTooLarge"),
            Some(429 | 503) => ("MaxDeliveryAttemptsExceeded", "Busy"),
            Some(404) => ("MaxDeliveryAttemptsExceeded", "NotFound"),
            Some(_) => ("MaxDeliveryAttemptsExceeded", "DeliveryFailed"),
            None => ("MaxDeliveryAttemptsExceeded", "SocketError"),
        };
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
        if self.checkpoint(&mut *tx, sequence).await? {
            // Keep original JSON numbers intact, including integers wider than u64.
            let data: String = sqlx::query_scalar(
                "SELECT json_array(CASE WHEN ? THEN
                    json_set(body, '$.deadletterreason', ?2, '$.deliveryattempts', ?3, '$.lastdeliveryoutcome', ?4)
                 ELSE json_set(json_insert(body, '$.dataVersion', ''), '$.deadLetterReason', ?2, '$.deliveryAttempts', ?3, '$.lastDeliveryOutcome', ?4,
                    '$.topic', ?5, '$.metadataVersion', '1') END)
                 FROM event_grid_events WHERE sequence=?6",
            ).bind(self.cloud).bind(reason).bind(attempts).bind(outcome).bind(self.topic_id()).bind(sequence)
                .fetch_one(&mut *tx).await?;
            let generation: String = sqlx::query_scalar("SELECT etag FROM containers WHERE name=?")
                .bind(container)
                .fetch_one(&mut *tx)
                .await?;
            let name = format!(
                "{}/{}/{}-{}.json",
                self.topic,
                self.name,
                sequence,
                Uuid::new_v4()
            );
            let (modified, tag) = blob::new_version();
            let upload = store::Upload {
                modified: &modified,
                tag: &tag,
                properties: &store::ContentProperties {
                    mime: "application/json".into(),
                    ..Default::default()
                },
                data: data.as_bytes(),
                overwrite: false,
            };
            if !store::insert_blob(&mut *tx, container, &generation, &name, &upload).await? {
                return Err(sqlx::Error::RowNotFound);
            }
        }
        tx.commit().await
    }

    fn discard(&self, sequence: i64, status: Option<StatusCode>) {
        eprintln!(
            "Event Grid: skipping event {sequence} for {}/{} ({})",
            self.topic,
            self.name,
            status.map_or_else(|| "transport error".into(), |s| s.to_string())
        );
    }

    async fn send(&self, event: Option<Bytes>, attempt: u32) -> Option<StatusCode> {
        let request = async {
            // Never resolve a hostname, use proxies or follow a redirect.
            let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).await?;
            if let Some(tls) = &self.tls {
                let stream = tls
                    .connect(ServerName::IpAddress(Ipv4Addr::LOCALHOST.into()), tcp)
                    .await?;
                self.exchange(stream, event, attempt).await
            } else {
                self.exchange(tcp, event, attempt).await
            }
        };
        timeout(Duration::from_secs(5), request).await.ok()?.ok()
    }

    async fn exchange(
        &self,
        stream: impl AsyncRead + AsyncWrite + Unpin,
        event: Option<Bytes>,
        attempt: u32,
    ) -> crate::Result<StatusCode> {
        let mut challenge = String::new();
        let validation = event.is_none();
        let request = Request::builder()
            .uri(self.uri.path_and_query().unwrap().clone())
            .header("host", self.uri.authority().unwrap().as_str())
            .header("connection", "close")
            .header("aeg-subscription-name", &self.name);
        let request = match event {
            None if self.cloud => request
                .method("OPTIONS")
                .header("WebHook-Request-Origin", ORIGIN)
                .header("WebHook-Request-Rate", "*")
                .body(Body::empty())?,
            None => {
                challenge = Uuid::new_v4().to_string();
                let now = chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now());
                let validation = json!([{
                    "id": Uuid::new_v4().to_string(), "topic": self.topic_id(), "subject": "",
                    "eventType": "Microsoft.EventGrid.SubscriptionValidationEvent",
                    "eventTime": now.to_rfc3339(), "data": {"validationCode": challenge},
                    "dataVersion": "1", "metadataVersion": "1"
                }]);
                request
                    .method("POST")
                    .header("content-type", "application/json")
                    .header("aeg-event-type", "SubscriptionValidation")
                    .body(Body::from(validation.to_string()))?
            }
            Some(body) => {
                let media = if self.cloud {
                    "application/cloudevents+json; charset=utf-8"
                } else {
                    "application/json; charset=utf-8"
                };
                request
                    .method("POST")
                    .header("aeg-event-type", "Notification")
                    .header("aeg-delivery-count", attempt)
                    .header("content-type", media)
                    .body(Body::from(body))?
            }
        };
        let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
        let response = async {
            let res = sender.send_request(request).await?;
            let status = res.status();
            if !validation || !status.is_success() {
                return Ok(status);
            }
            let allowed = if self.cloud {
                let origin = unique(res.headers(), "webhook-allowed-origin");
                matches!(origin, Some(ORIGIN | "*"))
                    && unique(res.headers(), "webhook-allowed-rate") == Some("*")
            } else {
                let bytes = to_bytes(Body::new(res.into_body()), 8192).await?;
                let answer: Value = serde_json::from_slice(&bytes)?;
                status == StatusCode::OK && answer["validationResponse"] == challenge
            };
            if !allowed {
                return Err("webhook validation refused".into());
            }
            Ok(status)
        };
        tokio::pin!(response);
        tokio::select! {
            result = &mut response => result,
            _ = connection => response.await,
        }
    }
}
