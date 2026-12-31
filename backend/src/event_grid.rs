//! Event Grid Basic custom topics. A successful publish commits the entire batch.
mod portal;
mod query;
mod webhook;
pub(crate) use portal::from_portal;
use tokio::sync::watch;
pub use webhook::deliver;

use crate::{config_tls::unique, storage};
use axum::{
    Router,
    extract::{Request, State},
    http::StatusCode,
    routing::post,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use iri_string::types::{UriReferenceStr, UriStr};
use serde::{Deserialize, Deserializer, de};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use std::{io::Read, path::Path};

const LIMIT: usize = 1024 * 1024;
const MAX_EVENTS: usize = 5_000;
const BAD: StatusCode = StatusCode::BAD_REQUEST;
const UNAUTHORIZED: StatusCode = StatusCode::UNAUTHORIZED;
const INTERNAL: StatusCode = StatusCode::INTERNAL_SERVER_ERROR;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Topic {
    name: String,
    schema: String,
    key: String,
    #[serde(default)]
    subscriptions: Vec<webhook::Definition>,
}

pub async fn init(
    db: &SqlitePool,
    file: Option<&Path>,
    ca: Option<&Path>,
) -> crate::Result<Vec<webhook::Hook>> {
    let topics: Vec<Topic> = if let Some(file) = file {
        let mut bytes = Vec::new();
        std::fs::File::open(file)?
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > LIMIT {
            return Err("Event Grid topics file exceeds 1 MiB".into());
        }
        serde_json::from_slice(&bytes).map_err(
            |_| "invalid Event Grid topics JSON; expected an array of name, schema and key",
        )?
    } else {
        Vec::new()
    };
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS event_grid_topics (
            name TEXT PRIMARY KEY, cloud INTEGER NOT NULL, key_hash BLOB UNIQUE NOT NULL
        );
        CREATE TABLE IF NOT EXISTS event_grid_events (
            sequence INTEGER PRIMARY KEY, topic TEXT NOT NULL REFERENCES event_grid_topics(name),
            body TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS event_grid_by_topic ON event_grid_events(topic, sequence);
        CREATE TABLE IF NOT EXISTS event_grid_subscriptions (
            topic TEXT NOT NULL REFERENCES event_grid_topics(name),
            name TEXT NOT NULL, endpoint TEXT NOT NULL, cursor INTEGER NOT NULL,
            PRIMARY KEY(topic, name)
        );",
    )
    .execute(&mut *tx)
    .await?;
    let legacy: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM pragma_table_info('event_grid_subscriptions') WHERE name='filter')",
    ).fetch_one(&mut *tx).await?;
    if legacy {
        sqlx::raw_sql(
            "ALTER TABLE event_grid_subscriptions ADD COLUMN filter TEXT NOT NULL DEFAULT '{}';
             ALTER TABLE event_grid_subscriptions ADD COLUMN dead_letter_container TEXT;",
        )
        .execute(&mut *tx)
        .await?;
    }
    for topic in topics {
        let name = topic.name.to_ascii_lowercase();
        if !(3..=50).contains(&name.len())
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || topic.key.is_empty()
            || !topic.key.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err("invalid Event Grid topic name or key".into());
        }
        let cloud = match topic.schema.as_str() {
            "CloudEvent" => true,
            "EventGrid" => false,
            _ => return Err("expected EventGrid or CloudEvent schema".into()),
        };
        let hash = Sha256::digest(topic.key.as_bytes());
        let inserted =
            sqlx::query("INSERT INTO event_grid_topics VALUES (?, ?, ?) ON CONFLICT DO NOTHING")
                .bind(&name)
                .bind(cloud)
                .bind(&hash[..])
                .execute(&mut *tx)
                .await?;
        if inserted.rows_affected() == 0 {
            let same: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM event_grid_topics WHERE name=? AND cloud=? AND key_hash=?)",
                ).bind(&name).bind(cloud).bind(&hash[..]).fetch_one(&mut *tx).await?;
            if !same {
                return Err("conflicting Event Grid topic name, schema or key".into());
            }
        }
        for subscription in topic.subscriptions {
            subscription.create(&mut tx, &name).await?;
        }
    }
    let hooks = webhook::load(&mut tx, ca).await?;
    tx.commit().await?;
    Ok(hooks)
}

pub fn router(db: SqlitePool, host: String, published: watch::Sender<()>) -> Router {
    Router::new()
        .route("/api/events", post(publish))
        .route("/topics/{name}/api/events", post(publish))
        .with_state((db, host, published))
}

// SQLite stores the original JSON. Reject ambiguous envelope names before
// serde_json can collapse them, without imposing this rule on nested data.
struct Envelope(Value);

impl<'de> Deserialize<'de> for Envelope {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Fields;

        impl<'de> de::Visitor<'de> for Fields {
            type Value = Envelope;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an event object")
            }

            fn visit_map<M: de::MapAccess<'de>>(self, mut map: M) -> Result<Envelope, M::Error> {
                let mut fields = serde_json::Map::new();
                while let Some((name, value)) = map.next_entry()? {
                    if fields.insert(name, value).is_some() {
                        return Err(de::Error::custom("duplicate event attribute"));
                    }
                }
                Ok(Envelope(Value::Object(fields)))
            }
        }

        deserializer.deserialize_map(Fields)
    }
}

fn valid_event(Envelope(event): &Envelope, cloud: bool) -> bool {
    let text = |field: &str| event[field].as_str().is_some_and(|s| !s.is_empty());
    let timestamp = |field: &str| {
        event[field]
            .as_str()
            .is_some_and(|s| chrono::DateTime::parse_from_rfc3339(s).is_ok())
    };
    if !text("id") {
        return false;
    }
    if cloud {
        let optional = |field: &str| event.get(field).filter(|v| !v.is_null());
        event["specversion"] == "1.0"
            && text("type")
            && event["source"]
                .as_str()
                .is_some_and(|s| !s.is_empty() && UriReferenceStr::new(s).is_ok())
            && (optional("time").is_none() || timestamp("time"))
            && (optional("subject").is_none() || text("subject"))
            && optional("dataschema")
                .is_none_or(|v| v.as_str().is_some_and(|s| UriStr::new(s).is_ok()))
            && optional("datacontenttype")
                .is_none_or(|v| v.as_str().is_some_and(|s| s.parse::<mime::Mime>().is_ok()))
            && event.get("data_base64").is_none_or(|encoded| {
                event.get("data").is_none()
                    && encoded.as_str().is_some_and(|s| STANDARD.decode(s).is_ok())
            })
    } else {
        text("eventType")
            && event["subject"].is_string()
            && timestamp("eventTime")
            && event.get("data").is_some()
            && event.get("dataVersion").is_none_or(Value::is_string)
            && event.get("metadataVersion").is_none_or(|v| v == "1")
            && event.get("topic").is_none()
    }
}

async fn publish(
    State((db, host, published)): State<(SqlitePool, String, watch::Sender<()>)>,
    req: Request,
) -> Result<StatusCode, StatusCode> {
    let (parts, body) = req.into_parts();
    if unique(&parts.headers, "host") != Some(host.as_str()) {
        return Err(BAD);
    }
    let key = unique(&parts.headers, "aeg-sas-key").ok_or(UNAUTHORIZED)?;
    let (topic, cloud): (String, bool) =
        sqlx::query_as("SELECT name, cloud FROM event_grid_topics WHERE key_hash=?")
            .bind(&Sha256::digest(key.as_bytes())[..])
            .fetch_optional(&db)
            .await
            .map_err(|_| INTERNAL)?
            .ok_or(UNAUTHORIZED)?;
    if parts.uri.path() != "/api/events"
        && !parts
            .uri
            .path()
            .eq_ignore_ascii_case(&format!("/topics/{topic}/api/events"))
    {
        return Err(UNAUTHORIZED);
    }
    if !query::valid_query(&parts.uri, cloud) {
        return Err(BAD);
    }
    ingest(&db, &published, &topic, cloud, &parts.headers, body).await
}

async fn ingest(
    db: &SqlitePool,
    published: &watch::Sender<()>,
    topic: &str,
    cloud: bool,
    headers: &axum::http::HeaderMap,
    mut body: axum::body::Body,
) -> Result<StatusCode, StatusCode> {
    let expected = if cloud {
        "application/cloudevents-batch+json"
    } else {
        "application/json"
    };
    let media = unique(headers, "content-type").ok_or(BAD)?;
    if !media
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .eq_ignore_ascii_case(expected)
    {
        return Err(BAD);
    }
    let bytes = storage::read_body(&mut body, LIMIT)
        .await
        .map_err(|err| err.0)?;
    let json = std::str::from_utf8(&bytes).map_err(|_| BAD)?;
    let events: Vec<Envelope> = serde_json::from_str(json).map_err(|_| BAD)?;
    if !(1..=MAX_EVENTS).contains(&events.len())
        || !events.iter().all(|event| valid_event(event, cloud))
    {
        return Err(BAD);
    }
    drop(events);
    // One statement is atomic and keeps numeric payloads out of a floating-point round trip.
    sqlx::query(
        "INSERT INTO event_grid_events(topic, body) SELECT ?, value FROM json_each(?) ORDER BY key",
    )
    .bind(topic)
    .bind(json)
    .execute(db)
    .await
    .map_err(|_| INTERNAL)?;
    published.send_replace(());
    Ok(StatusCode::OK)
}
