//! Portal requests share the AMQP broker and never acquire a message lock.
use super::{Body, Broker, Deserializable, Message, Value, admin, store, subscription, valid_name};
use axum::{
    extract::Request,
    http::{Method, StatusCode as Status},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use fe2o3_amqp_types::messaging::{AmqpValue, MessageId};
use serde_json::{Value as Json, json};
use sqlx::{Row, sqlite::SqliteRow};
use std::collections::HashMap;

const BAD: Status = Status::BAD_REQUEST;
const STALE: Status = Status::PRECONDITION_FAILED;
const ERROR: Status = Status::INTERNAL_SERVER_ERROR;
const PAGE: usize = 25;

pub(crate) async fn from_portal(broker: &Broker, request: Request) -> Result<Response, Status> {
    let (parts, mut body) = request.into_parts();
    let mut params = HashMap::new();
    for (k, v) in form_urlencoded::parse(parts.uri.query().unwrap_or_default().as_bytes()) {
        if !matches!(
            k.as_ref(),
            "kind" | "name" | "subscription" | "id" | "marker" | "dlq"
        ) || params.insert(k, v).is_some()
        {
            return Err(BAD);
        }
    }
    let get = |key: &str| params.get(key).map(|v| v.as_ref());
    let topic = match get("kind") {
        Some("queue") => false,
        Some("topic") => true,
        _ => return Err(BAD),
    };
    let path = match (get("name"), get("subscription")) {
        (None, None) if parts.method == Method::GET => None,
        (Some(name), None) if valid_name(name) => Some(name.to_owned()),
        (Some(name), Some(sub)) if topic => {
            let path = format!("{name}/Subscriptions/{sub}");
            subscription(&path).ok_or(BAD)?;
            Some(path)
        }
        _ => return Err(BAD),
    };
    let sub = get("subscription").is_some();
    let peek = path.is_some() && (!topic || sub);
    let dead = match get("dlq") {
        None => false,
        Some("1") if peek && parts.method == Method::GET => true,
        _ => return Err(BAD),
    };
    let id = || get("id").ok_or(BAD)?.parse::<i64>().map_err(|_| BAD);
    if parts.method == Method::PUT {
        let parent = if sub { Some(id()?) } else { None };
        admin::create(broker, path.as_deref().ok_or(BAD)?, topic, parent).await?;
        return Ok(Status::CREATED.into_response());
    }
    let mut conn = broker.db.acquire().await.map_err(|_| ERROR)?;
    let current: Option<i64> = if let Some(name) = &path {
        let found =
            sqlx::query_scalar("SELECT id FROM queues WHERE name=? AND topic=? AND quarantined=0")
                .bind(name)
                .bind(topic && !sub)
                .fetch_optional(&mut *conn)
                .await
                .map_err(|_| ERROR)?;
        Some(found.ok_or(if parts.method == Method::GET {
            Status::NOT_FOUND
        } else {
            STALE
        })?)
    } else {
        None
    };
    if parts.method == Method::GET {
        let marker = get("marker")
            .unwrap_or("0")
            .parse::<i64>()
            .map_err(|_| BAD)?;
        let mut items = if let Some(queue) = current.filter(|_| peek) {
            let rows = sqlx::query(
                "SELECT id,payload,attempts,until_ms,expires,reason,description FROM messages
                 WHERE queue=?1 AND dead=?2 AND id>?3
                   AND (expires IS NULL OR expires>?4 OR (locked=1 AND until_ms>?4))
                 ORDER BY id LIMIT ?5",
            )
            .bind(queue)
            .bind(dead)
            .bind(marker)
            .bind(store::now_ms())
            .bind((PAGE + 1) as i64)
            .fetch_all(&mut *conn)
            .await
            .map_err(|_| ERROR)?;
            // Release the broker's only connection before decoding AMQP bodies.
            drop(conn);
            rows.into_iter()
                .map(preview)
                .collect::<Result<Vec<_>, _>>()?
        } else {
            let rows: Vec<(String, i64)> = sqlx::query_as(
                "SELECT name,id FROM queues WHERE parent IS ? AND topic=? AND quarantined=0
                 AND id>? ORDER BY id LIMIT ?",
            )
            .bind(current)
            .bind(topic && current.is_none())
            .bind(marker)
            .bind((PAGE + 1) as i64)
            .fetch_all(&mut *conn)
            .await
            .map_err(|_| ERROR)?;
            drop(conn);
            rows.into_iter()
                .map(|(name, id)| json!({"name": name.rsplit('/').next(), "id": id.to_string()}))
                .collect()
        };
        let next = if items.len() > PAGE {
            items.pop();
            items[PAGE - 1][if peek { "sequence" } else { "id" }].clone()
        } else {
            Json::Null
        };
        let page = json!({"items":items,"next":next,"id":current.map(|v|v.to_string())});
        return Ok(([("content-type", "application/json")], page.to_string()).into_response());
    }
    drop(conn);
    let generation = id()?;
    if current != Some(generation) {
        return Err(STALE);
    }
    match parts.method {
        Method::DELETE => {
            admin::delete(
                broker.clone(),
                path.as_deref().ok_or(BAD)?,
                Some(generation),
            )
            .await?
        }
        Method::POST if !sub => {
            let bytes = crate::storage::read_body(&mut body, super::MAX_TEXT)
                .await
                .map_err(|e| e.0)?;
            std::str::from_utf8(&bytes).map_err(|_| BAD)?;
            let (payload, expires) = super::text_message(bytes.to_vec()).map_err(|_| ERROR)?;
            let inserted = if topic {
                broker.publish(generation, payload, expires).await
            } else {
                broker.send(generation, payload, expires).await
            }
            .map_err(|_| ERROR)?;
            if !inserted {
                return Err(STALE);
            }
        }
        Method::POST => return Err(BAD),
        _ => return Err(Status::METHOD_NOT_ALLOWED),
    }
    Ok(Status::NO_CONTENT.into_response())
}

fn preview(row: SqliteRow) -> Result<Json, Status> {
    let Deserializable(message): Deserializable<Message<Body<Value>>> =
        serde_amqp::from_slice(row.get("payload")).map_err(|_| ERROR)?;
    let message_id = match message.properties.and_then(|p| p.message_id) {
        Some(MessageId::String(s)) => s,
        Some(MessageId::Ulong(n)) => n.to_string(),
        Some(MessageId::Uuid(u)) => uuid::Uuid::from_bytes(*u.as_inner()).to_string(),
        Some(MessageId::Binary(b)) => STANDARD.encode(b),
        None => String::new(),
    };
    let (encoding, body) = match message.body {
        Body::Data(data) => {
            let bytes = data.iter().flat_map(|d| d.0.iter().copied()).collect();
            match String::from_utf8(bytes) {
                Ok(s) => ("text", s),
                Err(e) => ("base64", STANDARD.encode(e.into_bytes())),
            }
        }
        Body::Value(AmqpValue(Value::String(s))) => ("text", s),
        Body::Value(AmqpValue(Value::Binary(b))) => ("base64", STANDARD.encode(b)),
        Body::Empty => ("text", String::new()),
        other => ("amqp", format!("{other:?}")),
    };
    Ok(json!({
        "sequence": row.get::<i64,_>("id").to_string(),
        "messageId": message_id,
        "body": body,
        "encoding": encoding,
        "deliveryCount": row.get::<i64,_>("attempts"),
        "lockedUntil": row.get::<Option<i64>,_>("until_ms"),
        "expires": row.get::<Option<i64>,_>("expires"),
        "reason": row.get::<Option<String>,_>("reason"),
        "description": row.get::<Option<String>,_>("description")
    }))
}

#[cfg(test)]
mod tests {
    use super::super::{Serializable, enqueue};
    use super::*;
    use axum::body::{Body, to_bytes};
    use serde_json::Value;

    async fn call(b: &Broker, method: &str, query: &str) -> Result<Value, Status> {
        let req = Request::builder()
            .method(method)
            .uri(format!("/api/servicebus?{query}"))
            .body(Body::from("hello"))
            .unwrap();
        let res = from_portal(b, req).await?;
        assert!(res.status().is_success());
        if method != "GET" {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_slice(&to_bytes(res.into_body(), usize::MAX).await.unwrap()).unwrap())
    }

    #[tokio::test]
    async fn portal_pages_binary_messages_by_sequence() -> super::super::Result<()> {
        let b = Broker::init(
            sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(1)
                .connect("sqlite::memory:")
                .await?,
        )
        .await?;
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_index_info('message_peek') ORDER BY seqno")
                .fetch_all(&b.db)
                .await?;
        assert_eq!(columns, ["queue", "dead", "id"]);
        let list = call(&b, "GET", "kind=queue").await.unwrap();
        assert_eq!(list["items"], json!([{"name":"orders","id":"1"}]));
        let message = Message::builder().data(vec![255u8]).build();
        let (payload, _) = enqueue(&serde_amqp::to_vec(&Serializable(message))?)?;
        for _ in 0..=PAGE {
            b.send(1, payload.clone(), None).await?;
        }
        let q = "kind=queue&name=orders";
        let page = call(&b, "GET", q).await.unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), PAGE);
        let marker = page["next"].as_str().unwrap();
        let last = call(&b, "GET", &format!("{q}&marker={marker}"))
            .await
            .unwrap();
        assert_eq!(last["items"][0]["sequence"], (PAGE + 1).to_string());
        assert_eq!(last["items"][0]["encoding"], "base64");
        assert_eq!(last["items"][0]["body"], "/w==");
        assert!(last["next"].is_null());
        Ok(())
    }

    #[tokio::test]
    async fn portal_peek_preserves_locks_and_reads_dead_letters() -> super::super::Result<()> {
        let b = Broker::init(
            sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(1)
                .connect("sqlite::memory:")
                .await?,
        )
        .await?;
        let q = "kind=queue&name=orders";
        let send = format!("{q}&id=1");
        call(&b, "POST", &send).await.unwrap();
        let peek = call(&b, "GET", q).await.unwrap();
        assert_eq!(peek["items"][0]["body"], "hello");
        let msg = b.take(1, false, false).await?.unwrap();
        b.send(1, msg.payload, Some(1)).await?;
        let peek = call(&b, "GET", q).await.unwrap();
        assert_eq!(peek["items"].as_array().unwrap().len(), 1);
        // TTL elapsed on both messages; only the first lock is still valid.
        sqlx::raw_sql(
            "UPDATE messages SET expires=1 WHERE id=1;
             UPDATE messages SET locked=1,token=randomblob(16),until_ms=2 WHERE id=2;",
        )
        .execute(&b.db)
        .await?;
        let locked = call(&b, "GET", q).await.unwrap();
        assert_eq!(locked["items"].as_array().unwrap().len(), 1);
        assert_eq!(locked["items"][0]["lockedUntil"], msg.until);
        assert!(
            b.settle(
                1,
                msg.token,
                super::super::store::Outcome::DeadLetter(Some("test".into()), None)
            )
            .await?
        );
        let dead = call(&b, "GET", &format!("{q}&dlq=1")).await.unwrap();
        assert_eq!(dead["items"][0]["reason"], "test");
        assert_eq!(
            call(&b, "POST", &format!("{send}&dlq=1")).await,
            Err(Status::BAD_REQUEST)
        );
        Ok(())
    }

    #[tokio::test]
    async fn portal_topic_actions_pin_the_generation() -> super::super::Result<()> {
        let b = Broker::init(
            sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(1)
                .connect("sqlite::memory:")
                .await?,
        )
        .await?;
        let topic = "kind=topic&name=events";
        call(&b, "PUT", topic).await.unwrap();
        assert_eq!(call(&b, "PUT", topic).await, Err(Status::CONFLICT));
        let target = format!("{topic}&id=2");
        let sub = format!("{topic}&subscription=copy");
        call(&b, "PUT", &format!("{sub}&id=2")).await.unwrap();
        call(&b, "POST", &target).await.unwrap();
        assert_eq!(
            call(&b, "GET", &sub).await.unwrap()["items"][0]["body"],
            "hello"
        );
        call(&b, "DELETE", &target).await.unwrap();
        call(&b, "PUT", topic).await.unwrap();
        for (method, query) in [
            ("DELETE", target.clone()),
            ("POST", target),
            ("PUT", format!("{sub}&id=2")),
        ] {
            assert_eq!(
                call(&b, method, &query).await,
                Err(Status::PRECONDITION_FAILED)
            );
        }
        Ok(())
    }
}
