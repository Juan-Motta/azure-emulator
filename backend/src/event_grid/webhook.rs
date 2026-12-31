//! One independent, ordered delivery cursor per local subscription.
use crate::config_tls::unique;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, Uri},
};
use futures_util::future::join_all;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde::Deserialize;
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Definition {
    name: String,
    endpoint: String,
}

impl Definition {
    pub(super) async fn create(self, db: &mut SqliteConnection, topic: &str) -> crate::Result<()> {
        let name = self.name.to_ascii_lowercase();
        if !(3..=64).contains(&name.len())
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err("invalid Event Grid subscription name".into());
        }
        // A new subscription starts at the tail. Reapplying it never moves its cursor.
        let result = sqlx::query(
            "INSERT INTO event_grid_subscriptions(topic,name,endpoint,cursor)
             VALUES (?1,?2,?3,COALESCE((SELECT MAX(sequence) FROM event_grid_events WHERE topic=?1),0))
             ON CONFLICT(topic,name) DO UPDATE SET endpoint=excluded.endpoint
             WHERE endpoint=excluded.endpoint",
        ).bind(topic).bind(name).bind(self.endpoint).execute(db).await?;
        if result.rows_affected() == 0 {
            return Err("conflicting Event Grid subscription endpoint".into());
        }
        Ok(())
    }
}

pub struct Hook {
    topic: String,
    name: String,
    cloud: bool,
    cursor: i64,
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
    let rows = sqlx::query_as::<_, (String, String, bool, i64, String)>(
        "SELECT s.topic,s.name,t.cloud,s.cursor,s.endpoint FROM event_grid_subscriptions s
         JOIN event_grid_topics t ON t.name=s.topic LIMIT ?",
    )
    .bind((MAX_HOOKS + 1) as i64)
    .fetch_all(db)
    .await?;
    if rows.len() > MAX_HOOKS {
        return Err("at most 64 local Event Grid subscriptions are supported".into());
    }
    let mut hooks = Vec::new();
    for (topic, name, cloud, cursor, endpoint) in rows {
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

    async fn run(mut self, db: &SqlitePool, mut changes: watch::Receiver<()>) {
        let topic_id = self.topic_id();
        let mut validated = Some(self.validate().await);
        let mut attempt = 1;
        loop {
            let next: Option<(i64, String)> = retry_sql(async || {
                sqlx::query_as(
                    "SELECT sequence, CASE WHEN ? THEN body ELSE
                         json_array(json_insert(body, '$.topic', ?, '$.metadataVersion', '1', '$.dataVersion', ''))
                     END FROM event_grid_events
                     WHERE topic=? AND sequence>? ORDER BY sequence LIMIT 1",
                )
                .bind(self.cloud)
                .bind(&topic_id)
                .bind(&self.topic)
                .bind(self.cursor)
                .fetch_optional(db)
                .await
            }).await;
            let Some((sequence, body)) = next else {
                // A publisher can disconnect between SQLite commit and notification.
                if matches!(
                    timeout(Duration::from_secs(30), changes.changed()).await,
                    Ok(Err(_))
                ) {
                    return;
                }
                continue;
            };
            if validated.is_none_or(|at| at.elapsed() >= VALIDATION_TTL) {
                validated = Some(self.validate().await);
            }
            let status = self.send(Some(body), attempt).await;
            if status.is_none() {
                validated = None;
            }
            match status.map(|s| s.as_u16()) {
                Some(200..=299) => (),
                Some(400 | 401 | 403 | 413) => self.discard(sequence, status),
                _ if attempt >= MAX_ATTEMPTS => self.discard(sequence, status),
                _ => {
                    sleep(Duration::from_secs(1 << (attempt - 1))).await;
                    attempt += 1;
                    continue;
                }
            }
            // Retry only the checkpoint, never the already completed HTTP request.
            retry_sql(async || {
                sqlx::query("UPDATE event_grid_subscriptions SET cursor=? WHERE topic=? AND name=? AND cursor<?")
                    .bind(sequence).bind(&self.topic).bind(&self.name).bind(sequence)
                    .execute(db).await
            }).await;
            self.cursor = sequence;
            attempt = 1;
        }
    }

    fn discard(&self, sequence: i64, status: Option<StatusCode>) {
        eprintln!(
            "Event Grid: skipping event {sequence} for {}/{} ({})",
            self.topic,
            self.name,
            status.map_or_else(|| "transport error".into(), |s| s.to_string())
        );
    }

    async fn send(&self, event: Option<String>, attempt: u32) -> Option<StatusCode> {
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
        event: Option<String>,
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
