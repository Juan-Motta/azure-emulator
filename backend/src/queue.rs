use crate::{
    auth::{self, Query},
    storage::{Error, INVALID, Result, UNSUPPORTED, Xml, finish, read_body, valid_name},
};
use axum::{
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use sqlx::{Row, SqlitePool};
use std::{
    fmt::Write,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const MISSING: Error = Error(StatusCode::BAD_REQUEST, "MissingRequiredQueryParameter");
const NO_QUEUE: Error = Error(StatusCode::NOT_FOUND, "QueueNotFound");
const NO_MESSAGE: Error = Error(StatusCode::NOT_FOUND, "MessageNotFound");
const GENERATION: &str = "x-azemu-queue-generation";

// Set only by the in-process adapter, never by a signed SDK request.
#[derive(Clone)]
pub struct FromPortal;

fn generation_token(generation: &str) -> &str {
    if generation.is_empty() {
        "legacy"
    } else {
        generation
    }
}

const WEEK: i64 = 604800;
pub(crate) const MAX_MESSAGE_BYTES: usize = 64 * 1024;
// XML escapes like &quot; expand one byte to six; leave room for the envelope.
const MAX_XML_BYTES: usize = 6 * MAX_MESSAGE_BYTES + 1024;

pub async fn init(db: &SqlitePool) -> sqlx::Result<()> {
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::raw_sql(
        "
        CREATE TABLE IF NOT EXISTS queues (name TEXT PRIMARY KEY, generation TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS messages (
            id TEXT PRIMARY KEY, queue TEXT NOT NULL REFERENCES queues(name) ON DELETE CASCADE,
            text TEXT NOT NULL, inserted INTEGER NOT NULL, expires INTEGER NOT NULL,
            visible INTEGER NOT NULL, receipt TEXT NOT NULL, deliveries INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS messages_visible ON messages(queue, visible);
        CREATE INDEX IF NOT EXISTS queue_expiry ON messages(queue, expires);
        DROP INDEX IF EXISTS messages_expiry;
    ",
    )
    .execute(&mut *tx)
    .await?;
    let legacy: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM pragma_table_info('queues') WHERE name='generation')",
    )
    .fetch_one(&mut *tx)
    .await?;
    if legacy {
        // The empty generation is reserved for existing queues; new creates always use a UUID.
        sqlx::query("ALTER TABLE queues ADD COLUMN generation TEXT NOT NULL DEFAULT ''")
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

pub async fn create<'a>(db: impl sqlx::SqliteExecutor<'a>, name: &str) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "INSERT INTO queues(name,generation) VALUES (?,?) ON CONFLICT(name) DO NOTHING",
    )
    .bind(name)
    .bind(Uuid::new_v4().to_string())
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn handle(State(db): State<SqlitePool>, request: Request) -> Response {
    let (parts, mut body) = request.into_parts();
    let response = dispatch(&db, &parts, &mut body).await.into_response();
    finish(&parts, &body, response)
}

fn parameters(q: &Query, allowed: &[&str]) -> Result<()> {
    if q.keys()
        .any(|k| k != "timeout" && !allowed.contains(&k.as_str()))
    {
        return Err(UNSUPPORTED);
    }
    Ok(())
}

fn number(q: &Query, key: &str, default: i64, range: std::ops::RangeInclusive<i64>) -> Result<i64> {
    let Some(value) = q.get(key) else {
        return Ok(default);
    };
    value
        .parse()
        .ok()
        .filter(|v| range.contains(v))
        .ok_or(INVALID)
}

async fn dispatch(db: &SqlitePool, p: &Parts, body: &mut Body) -> Result<Response> {
    let q = auth::verify(p).ok_or(Error(StatusCode::FORBIDDEN, "AuthenticationFailed"))?;
    crate::testing::check_failure(p)?;
    let portal = p.extensions.get::<FromPortal>().is_some();
    let mut path = p.uri.path().trim_start_matches('/').splitn(3, '/');
    let account = path.next();
    let name = path.next().unwrap_or_default();
    if p.headers
        .keys()
        .any(|k| k.as_str().starts_with("x-ms-meta-") || k.as_str().starts_with("if-"))
    {
        return Err(UNSUPPORTED);
    }
    if account == Some(auth::ACCOUNT)
        && name.is_empty()
        && path.next().is_none()
        && p.method == Method::GET
        && q.get("comp").is_some_and(|v| v == "list")
    {
        return list(db, p, &q, portal).await;
    }
    if account != Some(auth::ACCOUNT) || !valid_name(name) {
        return Err(Error(StatusCode::BAD_REQUEST, "InvalidResourceName"));
    }
    match (&p.method, path.next()) {
        (&Method::PUT, None) => {
            parameters(&q, &[])?;
            Ok(if create(db, name).await? {
                StatusCode::CREATED
            } else {
                StatusCode::NO_CONTENT
            }
            .into_response())
        }
        (&Method::POST, Some("messages")) => send(db, name, &q, body).await,
        (&Method::GET, Some("messages")) => read(db, name, &q, portal).await,
        (&Method::DELETE, target @ (None | Some("messages"))) => {
            parameters(&q, &[])?;
            let (mut tx, generation) = messages(db, name).await?;
            if portal {
                let expected = p.headers.get(GENERATION).ok_or(INVALID)?;
                if expected != generation_token(&generation) {
                    return Err(Error(
                        StatusCode::PRECONDITION_FAILED,
                        "QueueGenerationMismatch",
                    ));
                }
            }
            let sql = if target.is_some() {
                "DELETE FROM messages WHERE queue=?"
            } else {
                "DELETE FROM queues WHERE name=?"
            };
            sqlx::query(sql).bind(name).execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        (&Method::DELETE | &Method::PUT, Some(rest)) if rest.starts_with("messages/") => {
            let id = &rest["messages/".len()..];
            if id.is_empty() || id.contains('/') {
                return Err(UNSUPPORTED);
            }
            let receipt = q.get("popreceipt").ok_or(MISSING)?;
            let change = if p.method == Method::PUT {
                parameters(&q, &["popreceipt", "visibilitytimeout"])?;
                if !q.contains_key("visibilitytimeout") {
                    return Err(MISSING);
                }
                let delay = number(&q, "visibilitytimeout", 0, 0..=WEEK)?;
                MessageChange::Update {
                    delay,
                    text: message_text(body).await?,
                }
            } else {
                parameters(&q, &["popreceipt"])?;
                MessageChange::Delete
            };
            modify(db, name, id, receipt, change).await
        }
        _ => Err(UNSUPPORTED),
    }
}

async fn list(db: &SqlitePool, p: &Parts, q: &Query, portal: bool) -> Result<Response> {
    parameters(q, &["comp", "prefix", "marker", "maxresults"])?;
    let prefix = q.get("prefix").map_or("", String::as_str);
    let marker = q.get("marker").map_or("", String::as_str);
    if prefix
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'))
        || (!marker.is_empty() && !valid_name(marker))
    {
        return Err(INVALID);
    }
    let limit = number(q, "maxresults", 5000, 1..=i64::MAX)?.min(5000);
    // The first unreturned name starts the next page, even if earlier queues disappear.
    let names: Vec<(String, String)> = sqlx::query_as(
        "SELECT name,generation FROM queues WHERE name>=? AND name<? ORDER BY name LIMIT ?",
    )
    .bind(marker.max(prefix))
    .bind(format!("{prefix}\u{10ffff}"))
    .bind(limit + 1)
    .fetch_all(db)
    .await?;
    let host = p
        .headers
        .get("host")
        .and_then(|h| h.to_str().ok())
        .ok_or(INVALID)?;
    let mut xml = format!(
        "<EnumerationResults ServiceEndpoint=\"http://{}/{}/\">",
        Xml(host),
        auth::ACCOUNT
    );
    for (key, tag) in [
        ("prefix", "Prefix"),
        ("marker", "Marker"),
        ("maxresults", "MaxResults"),
    ] {
        if let Some(value) = q.get(key) {
            write!(xml, "<{tag}>{}</{tag}>", Xml(value)).unwrap();
        }
    }
    xml.push_str("<Queues>");
    for (name, generation) in names.iter().take(limit as usize) {
        xml.push_str("<Queue");
        if portal {
            write!(xml, " Generation=\"{}\"", Xml(generation_token(generation))).unwrap();
        }
        write!(xml, "><Name>{}</Name></Queue>", Xml(name)).unwrap();
    }
    let next = names
        .get(limit as usize)
        .map_or("", |(name, _)| name.as_str());
    write!(
        xml,
        "</Queues><NextMarker>{}</NextMarker></EnumerationResults>",
        Xml(next)
    )
    .unwrap();
    Ok(([("content-type", "application/xml")], xml).into_response())
}

enum MessageChange {
    Delete,
    Update { delay: i64, text: Option<String> },
}

async fn modify(
    db: &SqlitePool,
    name: &str,
    id: &str,
    receipt: &str,
    change: MessageChange,
) -> Result<Response> {
    let (mut tx, _) = messages(db, name).await?;
    let time = now();
    let row =
        sqlx::query("SELECT receipt,expires FROM messages WHERE queue=? AND id=? AND expires>?")
            .bind(name)
            .bind(id)
            .bind(time)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(NO_MESSAGE)?;
    if row.get::<&str, _>("receipt") != receipt {
        return Err(Error(StatusCode::BAD_REQUEST, "PopReceiptMismatch"));
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    if let MessageChange::Update { delay, text } = change {
        let visible = time + delay * 1000;
        if visible > row.get::<i64, _>("expires") {
            return Err(INVALID);
        }
        let next = Uuid::new_v4().to_string();
        sqlx::query("UPDATE messages SET text=COALESCE(?,text),visible=?,receipt=? WHERE id=?")
            .bind(text)
            .bind(visible)
            .bind(&next)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        response
            .headers_mut()
            .insert("x-ms-popreceipt", next.parse().unwrap());
        response
            .headers_mut()
            .insert("x-ms-time-next-visible", date(visible).parse().unwrap());
    } else {
        sqlx::query("DELETE FROM messages WHERE id=?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(response)
}

// Millisecond timestamps keep a one-second visibility window from rounding down to zero.
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn date(ms: i64) -> String {
    httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_millis(ms as u64))
}

async fn messages(
    db: &SqlitePool,
    name: &str,
) -> Result<(sqlx::Transaction<'static, sqlx::Sqlite>, String)> {
    // Reserve the writer before reading receipts, even when there is nothing to expire.
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let generation = sqlx::query_scalar("SELECT generation FROM queues WHERE name=?")
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(NO_QUEUE)?;
    Ok((tx, generation))
}

// Expiry is enforced by the queries, independently of this bounded housekeeping.
async fn prune(tx: &mut sqlx::SqliteConnection, name: &str, time: i64) -> Result<()> {
    sqlx::query(
        "DELETE FROM messages WHERE rowid IN (
            SELECT rowid FROM messages WHERE queue=? AND expires<=? ORDER BY expires LIMIT 64
        )",
    )
    .bind(name)
    .bind(time)
    .execute(tx)
    .await?;
    Ok(())
}

fn response(status: StatusCode, entries: String) -> Response {
    (
        status,
        [("content-type", "application/xml")],
        format!("<QueueMessagesList>{entries}</QueueMessagesList>"),
    )
        .into_response()
}

async fn message_text(body: &mut Body) -> Result<Option<String>> {
    let invalid = || Error(StatusCode::BAD_REQUEST, "InvalidXmlDocument");
    let bytes = read_body(body, MAX_XML_BYTES).await?;
    if bytes.is_empty() {
        return Ok(None);
    }
    let doc = roxmltree::Document::parse(std::str::from_utf8(&bytes).map_err(|_| invalid())?)
        .map_err(|_| invalid())?;
    let root = doc.root_element();
    let child = root.first_element_child().ok_or_else(invalid)?;
    if !root.has_tag_name("QueueMessage")
        || !child.has_tag_name("MessageText")
        || child.next_sibling_element().is_some()
        || child.first_element_child().is_some()
    {
        return Err(invalid());
    }
    let text: String = child
        .children()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect();
    if text.len() > MAX_MESSAGE_BYTES {
        return Err(Error(StatusCode::BAD_REQUEST, "MessageTooLarge"));
    }
    Ok(Some(text))
}

async fn send(db: &SqlitePool, name: &str, q: &Query, body: &mut Body) -> Result<Response> {
    parameters(q, &["visibilitytimeout", "messagettl"])?;
    let ttl = number(q, "messagettl", WEEK, 1..=WEEK)?;
    let delay = number(q, "visibilitytimeout", 0, 0..=ttl - 1)?;
    // Never hold the connection while reading the body. The queue may be recreated meanwhile.
    let generation: String = sqlx::query_scalar("SELECT generation FROM queues WHERE name=?")
        .bind(name)
        .fetch_optional(db)
        .await?
        .ok_or(NO_QUEUE)?;
    let text = message_text(body)
        .await?
        .ok_or(Error(StatusCode::BAD_REQUEST, "InvalidXmlDocument"))?;
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let (id, receipt, inserted, expires, visible) =
        insert(&mut tx, name, &generation, text, ttl, delay).await?;
    prune(&mut tx, name, inserted).await?;
    tx.commit().await?;
    Ok(response(
        StatusCode::CREATED,
        format!(
            "<QueueMessage><MessageId>{id}</MessageId><InsertionTime>{}</InsertionTime><ExpirationTime>{}</ExpirationTime><PopReceipt>{receipt}</PopReceipt><TimeNextVisible>{}</TimeNextVisible></QueueMessage>",
            date(inserted),
            date(expires),
            date(visible)
        ),
    ))
}

async fn read(db: &SqlitePool, name: &str, q: &Query, portal: bool) -> Result<Response> {
    parameters(q, &["peekonly", "numofmessages", "visibilitytimeout"])?;
    let peek = match q.get("peekonly").map(String::as_str) {
        Some("true") if !q.contains_key("visibilitytimeout") => true,
        None | Some("false") => false,
        _ => return Err(INVALID),
    };
    let count = number(q, "numofmessages", 1, 1..=32)?;
    let timeout = number(q, "visibilitytimeout", 30, 1..=WEEK)?;
    let (mut tx, generation) = messages(db, name).await?;
    let time = now();
    let rows = sqlx::query(
        "SELECT id,text,inserted,expires,deliveries FROM messages
        WHERE queue=? AND visible<=? AND expires>? ORDER BY visible,rowid LIMIT ?",
    )
    .bind(name)
    .bind(time)
    .bind(time)
    .bind(count)
    .fetch_all(&mut *tx)
    .await?;
    let mut entries = String::new();
    for row in rows {
        let id: &str = row.get("id");
        let mut deliveries: i64 = row.get("deliveries");
        write!(entries,"<QueueMessage><MessageId>{id}</MessageId><InsertionTime>{}</InsertionTime><ExpirationTime>{}</ExpirationTime>",date(row.get("inserted")),date(row.get("expires"))).unwrap();
        if !peek {
            let receipt = Uuid::new_v4().to_string();
            let visible = time + timeout * 1000;
            deliveries += 1;
            sqlx::query("UPDATE messages SET receipt=?,visible=?,deliveries=? WHERE id=?")
                .bind(&receipt)
                .bind(visible)
                .bind(deliveries)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            write!(
                entries,
                "<PopReceipt>{receipt}</PopReceipt><TimeNextVisible>{}</TimeNextVisible>",
                date(visible)
            )
            .unwrap();
        }
        write!(
            entries,
            "<DequeueCount>{deliveries}</DequeueCount><MessageText>{}</MessageText></QueueMessage>",
            Xml(row.get("text"))
        )
        .unwrap();
    }
    prune(&mut tx, name, time).await?;
    tx.commit().await?;
    let mut result = response(StatusCode::OK, entries);
    if peek && portal {
        result.headers_mut().insert(
            GENERATION,
            generation_token(&generation).parse().map_err(|_| INVALID)?,
        );
    }
    Ok(result)
}

async fn insert(
    tx: &mut sqlx::SqliteConnection,
    name: &str,
    generation: &str,
    text: String,
    ttl: i64,
    delay: i64,
) -> Result<(String, String, i64, i64, i64)> {
    let id = Uuid::new_v4().to_string();
    let receipt = Uuid::new_v4().to_string();
    let inserted = now();
    let expires = inserted + ttl * 1000;
    let visible = inserted + delay * 1000;
    let stored = sqlx::query(
        "INSERT INTO messages(id,queue,text,inserted,expires,visible,receipt)
         SELECT ?,name,?,?,?,?,? FROM queues WHERE name=? AND generation=?",
    )
    .bind(&id)
    .bind(text)
    .bind(inserted)
    .bind(expires)
    .bind(visible)
    .bind(&receipt)
    .bind(name)
    .bind(generation)
    .execute(tx)
    .await?;
    if stored.rows_affected() == 0 {
        return Err(NO_QUEUE);
    }
    Ok((id, receipt, inserted, expires, visible))
}

pub(crate) async fn seed(
    tx: &mut sqlx::SqliteConnection,
    name: &str,
    messages: Vec<String>,
) -> Result<()> {
    let generation: String = sqlx::query_scalar("SELECT generation FROM queues WHERE name=?")
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(NO_QUEUE)?;
    for text in messages {
        insert(tx, name, &generation, text, WEEK, 0).await?;
    }
    Ok(())
}
