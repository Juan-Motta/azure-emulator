//! The portal authorizes local access by topic name, never by exporting a topic key.
use super::{BAD, INTERNAL, ingest};
use axum::{
    extract::Request,
    http::{Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use sqlx::SqlitePool;
use std::collections::HashMap;
use tokio::sync::watch;

const JSON: [(&str, &str); 1] = [("content-type", "application/json")];
const PAGE: usize = 25;
const PREVIEW: usize = 128;

// SQLite text substr stops at NUL. Read a byte prefix covering 128 full UTF-8
// characters plus one byte; any partial character is beyond the displayed text.
const PREVIEW_BYTES: i64 = (4 * PREVIEW + 1) as i64;

fn preview(bytes: Vec<u8>) -> String {
    let text = String::from_utf8_lossy(&bytes);
    match text.char_indices().nth(PREVIEW) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.into_owned(),
    }
}

fn schema(cloud: bool) -> &'static str {
    if cloud { "CloudEvent" } else { "EventGrid" }
}

fn page(mut items: Vec<Value>, key: &str, cloud: Option<bool>) -> Response {
    let next = if items.len() > PAGE {
        items.pop();
        items[PAGE - 1][key].clone()
    } else {
        Value::Null
    };
    let mut result = json!({"items": items, "next": next});
    if let Some(cloud) = cloud {
        result["schema"] = schema(cloud).into();
    }
    (JSON, result.to_string()).into_response()
}

fn sequence(value: &str) -> Result<i64, StatusCode> {
    value.parse::<i64>().ok().filter(|n| *n > 0).ok_or(BAD)
}

pub(crate) async fn from_portal(
    db: &SqlitePool,
    published: &watch::Sender<()>,
    request: Request,
) -> Result<Response, StatusCode> {
    let (parts, body) = request.into_parts();
    if !matches!(parts.method, Method::GET | Method::POST) {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    let mut params = HashMap::new();
    for (k, v) in form_urlencoded::parse(parts.uri.query().unwrap_or_default().as_bytes()) {
        if !matches!(
            k.as_ref(),
            "topic" | "sequence" | "subscriptions" | "marker"
        ) || v.is_empty()
            || params.insert(k, v).is_some()
        {
            return Err(BAD);
        }
    }
    let get = |key: &str| params.get(key).map(|v| v.as_ref());
    let marker = get("marker");
    let limit = (PAGE + 1) as i64;
    let Some(topic) = get("topic") else {
        if parts.method != Method::GET
            || get("sequence").is_some()
            || get("subscriptions").is_some()
        {
            return Err(BAD);
        }
        let rows = sqlx::query_as::<_, (String, bool)>(
            "SELECT name, cloud FROM event_grid_topics WHERE name > ? ORDER BY name LIMIT ?",
        )
        .bind(marker.unwrap_or(""))
        .bind(limit)
        .fetch_all(db)
        .await
        .map_err(|_| INTERNAL)?;
        let items = rows
            .into_iter()
            .map(|(name, cloud)| json!({"name":name,"schema":schema(cloud)}))
            .collect();
        return Ok(page(items, "name", None));
    };
    let topic = topic.to_ascii_lowercase();
    let cloud: bool = sqlx::query_scalar("SELECT cloud FROM event_grid_topics WHERE name=?")
        .bind(&topic)
        .fetch_optional(db)
        .await
        .map_err(|_| INTERNAL)?
        .ok_or(StatusCode::NOT_FOUND)?;
    if parts.method == Method::POST {
        if params.len() != 1 {
            return Err(BAD);
        }
        return ingest(db, published, &topic, cloud, &parts.headers, body)
            .await
            .map(IntoResponse::into_response);
    }
    match (get("sequence"), get("subscriptions")) {
        (Some(id), None) if marker.is_none() => {
            let raw: String = sqlx::query_scalar(
                "SELECT body FROM event_grid_events WHERE topic=? AND sequence=?",
            )
            .bind(&topic)
            .bind(sequence(id)?)
            .fetch_optional(db)
            .await
            .map_err(|_| INTERNAL)?
            .ok_or(StatusCode::NOT_FOUND)?;
            Ok((JSON, raw).into_response())
        }
        (None, Some("1")) => {
            let rows = sqlx::query_as::<_, (String, String, String, i64, Option<String>)>(
                "SELECT name, endpoint, filter, cursor, dead_letter_container FROM event_grid_subscriptions
                 WHERE topic=? AND name > ? ORDER BY name LIMIT ?",
            )
            .bind(&topic)
            .bind(marker.unwrap_or(""))
            .bind(limit)
            .fetch_all(db)
            .await
            .map_err(|_| INTERNAL)?;
            let mut items = Vec::new();
            for (name, endpoint, filter, cursor, container) in rows {
                let uri: Uri = endpoint.parse().map_err(|_| INTERNAL)?;
                let origin = format!(
                    "{}://{}",
                    uri.scheme_str().ok_or(INTERNAL)?,
                    uri.authority().ok_or(INTERNAL)?
                );
                let filter: Value = serde_json::from_str(&filter).map_err(|_| INTERNAL)?;
                items.push(json!({"name": name, "endpoint": origin, "filter":filter,
                                  "cursor":cursor.to_string(), "deadLetterContainer":container}));
            }
            Ok(page(items, "name", Some(cloud)))
        }
        (None, None) => {
            let (kind, time) = if cloud {
                ("$.type", "$.time")
            } else {
                ("$.eventType", "$.eventTime")
            };
            let rows =
                sqlx::query_as::<_, (i64, Vec<u8>, Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>)>(
                    "SELECT sequence, substr(CAST(json_extract(body, '$.id') AS BLOB), 1, ?1),
                        substr(CAST(json_extract(body, ?2) AS BLOB), 1, ?1),
                        substr(CAST(json_extract(body, '$.subject') AS BLOB), 1, ?1),
                        substr(CAST(json_extract(body, ?3) AS BLOB), 1, ?1)
                 FROM event_grid_events WHERE topic=?4 AND sequence < ?5
                 ORDER BY sequence DESC LIMIT ?6",
                )
                .bind(PREVIEW_BYTES)
                .bind(kind)
                .bind(time)
                .bind(&topic)
                .bind(marker.map(sequence).transpose()?.unwrap_or(i64::MAX))
                .bind(limit)
                .fetch_all(db)
                .await
                .map_err(|_| INTERNAL)?;
            let items = rows
                .into_iter()
                .map(|(sequence, id, kind, subject, time)| {
                    json!({
                        "sequence": sequence.to_string(), "id": preview(id), "type": preview(kind),
                        "time": time.map(preview), "subject": subject.map(preview)
                    })
                })
                .collect();
            Ok(page(items, "sequence", Some(cloud)))
        }
        _ => Err(BAD),
    }
}
