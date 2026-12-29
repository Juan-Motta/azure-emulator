//! App Configuration key-values. The HTTPS adapter authenticates the raw request first.
use crate::{config_tls, identity};
use axum::{
    http::{Method, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};
use std::{collections::BTreeMap, sync::Arc, time::SystemTime};
use uuid::Uuid;

const BAD: StatusCode = StatusCode::BAD_REQUEST;
const INTERNAL: StatusCode = StatusCode::INTERNAL_SERVER_ERROR;
const PAGE: usize = 100;
const MAX_SIZE: usize = 10 * 1024;
type Query = BTreeMap<String, String>;
type Result<T> = std::result::Result<T, StatusCode>;

pub async fn init(db: &SqlitePool) -> sqlx::Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS settings (
        key TEXT NOT NULL, label TEXT NOT NULL, document TEXT NOT NULL,
        PRIMARY KEY(key,label))",
    )
    .execute(db)
    .await?;
    Ok(())
}

fn response(data: &Value, content_type: &str) -> Response {
    ([("content-type", content_type)], data.to_string()).into_response()
}

pub fn router(
    db: SqlitePool,
    host: String,
    verifier: Option<Arc<identity::Verifier>>,
) -> axum::Router {
    axum::Router::new().fallback(move |req: axum::extract::Request| async move {
        let (parts, mut body) = req.into_parts();
        let bearer = verifier.as_ref().zip(identity::bearer(&parts.headers));
        if let Some((verifier, token)) = bearer {
            let role = config_tls::unique(&parts.headers, "host")
                .filter(|value| *value == host)
                .and_then(|_| verifier.verify(token, &identity::CONFIG).ok());
            let Some(role) = role else {
                return unauthorized(r#"HMAC-SHA256, Bearer error="invalid_token", error_description="Authorization token failed validation""#);
            };
            if !role.allows(&parts.method) {
                return problem(StatusCode::FORBIDDEN);
            }
        }
        // Allow JSON escaping overhead; the decoded setting has its own limit.
        let bytes = match crate::storage::read_body(&mut body, 8 * MAX_SIZE).await {
            Ok(bytes) => bytes,
            Err(err) => return (err.0, [(header::CONNECTION, "close")]).into_response(),
        };
        if bearer.is_none() && !config_tls::signed(&parts, &bytes, &host) {
            return unauthorized(if verifier.is_some() { "HMAC-SHA256, Bearer" } else { "HMAC-SHA256" });
        }
        handle(&db, &parts, &bytes).await
    })
}

fn unauthorized(challenge: &'static str) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, challenge)],
    )
        .into_response()
}

async fn handle(db: &SqlitePool, parts: &Parts, body: &[u8]) -> Response {
    dispatch(db, parts, body).await.unwrap_or_else(problem)
}

fn problem(status: StatusCode) -> Response {
    let problem = json!({"status":status.as_u16(), "title": status.canonical_reason()});
    (
        status,
        [("content-type", "application/problem+json")],
        problem.to_string(),
    )
        .into_response()
}

async fn dispatch(db: &SqlitePool, p: &Parts, body: &[u8]) -> Result<Response> {
    let mut query = Query::new();
    let list = matches!(p.uri.path(), "/kv" | "/kv/");
    for (name, value) in form_urlencoded::parse(p.uri.query().unwrap_or_default().as_bytes()) {
        match name.as_ref() {
            "label" | "api-version" => (),
            "key" | "after" if list => (),
            _ => return Err(BAD),
        }
        if query
            .insert(name.into_owned(), value.into_owned())
            .is_some()
        {
            return Err(BAD);
        }
    }
    if query.get("api-version").is_none_or(|v| v.trim().is_empty()) {
        return Err(BAD);
    }
    if p.method == Method::GET && p.headers.contains_key("accept-datetime") {
        return Err(StatusCode::NOT_IMPLEMENTED);
    }
    if list {
        if p.method != Method::GET {
            return Err(StatusCode::METHOD_NOT_ALLOWED);
        }
        if p.headers.contains_key(header::IF_MATCH) || p.headers.contains_key(header::IF_NONE_MATCH)
        {
            return Err(StatusCode::NOT_IMPLEMENTED);
        }
        return page(db, query).await;
    }
    let key = percent_decode_str(
        p.uri
            .path()
            .strip_prefix("/kv/")
            .ok_or(StatusCode::NOT_FOUND)?,
    )
    .decode_utf8()
    .map_err(|_| BAD)?;
    let label = query.get("label").map(String::as_str).unwrap_or("");
    let label = if label == "\0" { "" } else { label };
    validate_key(&key, label)?;
    let next = match p.method {
        Method::PUT => Some(setting(
            &key,
            label,
            serde_json::from_slice(body).map_err(|_| BAD)?,
        )?),
        Method::GET | Method::DELETE => None,
        _ => return Err(StatusCode::METHOD_NOT_ALLOWED),
    };

    let mut tx = db
        .begin_with(if p.method == Method::GET {
            "BEGIN"
        } else {
            "BEGIN IMMEDIATE"
        })
        .await
        .map_err(|_| INTERNAL)?;
    let document: Option<String> =
        sqlx::query_scalar("SELECT document FROM settings WHERE key=? AND label=?")
            .bind(&*key)
            .bind(label)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| INTERNAL)?;
    let old = document
        .as_deref()
        .map(serde_json::from_str::<Value>)
        .transpose()
        .map_err(|_| INTERNAL)?;
    let etag = old.as_ref().map(|item| item["etag"].to_string());
    for (header, positive) in [(header::IF_MATCH, true), (header::IF_NONE_MATCH, false)] {
        if p.headers.get_all(&header).iter().count() > 1 {
            return Err(BAD);
        }
        if let Some(value) = p.headers.get(&header) {
            let value = value.to_str().map_err(|_| BAD)?;
            let wildcard = matches!(value, "*" | r#""*""#);
            if !wildcard {
                let tag = value
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .ok_or(BAD)?;
                if tag.bytes().any(|b| !b.is_ascii_graphic() || b == b'"') {
                    return Err(BAD);
                }
            }
            let matches = etag.as_ref().is_some_and(|tag| wildcard || value == tag);
            if matches != positive {
                if !positive && p.method == Method::GET {
                    return Ok(
                        (StatusCode::NOT_MODIFIED, [(header::ETAG, etag.unwrap())]).into_response()
                    );
                }
                return Err(StatusCode::PRECONDITION_FAILED);
            }
        }
    }
    if let Some(item) = &next {
        save(&mut tx, &key, label, item).await?;
    } else if p.method == Method::DELETE {
        sqlx::query("DELETE FROM settings WHERE key=? AND label=?")
            .bind(&*key)
            .bind(label)
            .execute(&mut *tx)
            .await
            .map_err(|_| INTERNAL)?;
    }
    tx.commit().await.map_err(|_| INTERNAL)?;
    let Some(item) = next.or(old) else {
        return if p.method == Method::DELETE {
            Ok(StatusCode::NO_CONTENT.into_response())
        } else {
            Err(StatusCode::NOT_FOUND)
        };
    };
    let mut result = response(&item, "application/vnd.microsoft.appconfig.kv+json");
    result.headers_mut().insert(
        header::ETAG,
        item["etag"].to_string().parse().map_err(|_| INTERNAL)?,
    );
    Ok(result)
}

fn validate_key(key: &str, label: &str) -> Result<()> {
    if matches!(key, "" | "." | "..")
        || key.contains(['\0', '%'])
        || label.contains('\0')
        || key.len() + label.len() > MAX_SIZE
    {
        return Err(BAD);
    }
    Ok(())
}

async fn save(tx: &mut sqlx::SqliteConnection, key: &str, label: &str, item: &Value) -> Result<()> {
    sqlx::query(
        "INSERT INTO settings VALUES (?,?,?) ON CONFLICT(key,label)
            DO UPDATE SET document=excluded.document",
    )
    .bind(key)
    .bind(label)
    .bind(item.to_string())
    .execute(tx)
    .await
    .map_err(|_| INTERNAL)?;
    Ok(())
}

pub(crate) async fn seed(
    tx: &mut sqlx::SqliteConnection,
    key: &str,
    label: &str,
    data: serde_json::Map<String, Value>,
) -> Result<()> {
    validate_key(key, label)?;
    let item = setting(key, label, data)?;
    save(tx, key, label, &item).await
}

fn setting(key: &str, label: &str, mut data: serde_json::Map<String, Value>) -> Result<Value> {
    let mut size = key.len() + label.len();
    let value = data.remove("value").unwrap_or(Value::Null);
    let content = data.remove("content_type").unwrap_or(Value::Null);
    let tags = match data.remove("tags") {
        None | Some(Value::Null) => serde_json::Map::new(),
        Some(Value::Object(tags)) => tags,
        _ => return Err(BAD),
    };
    for v in [&value, &content].into_iter().chain(tags.values()) {
        if !v.is_null() {
            size += v.as_str().ok_or(BAD)?.len();
        }
    }
    size += tags.keys().map(String::len).sum::<usize>();
    if size > MAX_SIZE {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    Ok(json!({
        "key": key, "label": (!label.is_empty()).then_some(label),
        "value": value, "content_type": content, "tags": tags,
        "locked": false, "etag": Uuid::new_v4().simple().to_string(),
        "last_modified": DateTime::<Utc>::from(SystemTime::now()).to_rfc3339(),
    }))
}

// Bind a prefix or a JSON array of exact values. Empty prefix matches every row.
fn filter(input: Option<&String>, label: bool) -> Result<(Option<&str>, String)> {
    let input = input.map(String::as_str).unwrap_or("*");
    if let Some(prefix) = input.strip_suffix('*') {
        if prefix.contains(['*', ',', '\0', '\\']) {
            return Err(BAD);
        }
        return Ok((Some(prefix), "[]".into()));
    }
    let mut values = Vec::new();
    for part in input.split(',') {
        if values.len() == 5 || part.contains(['*', '\\']) {
            return Err(BAD);
        }
        if label && (part == "\0" || part.is_empty()) {
            values.push("");
        } else if part.is_empty() || part.contains('\0') {
            return Err(BAD);
        } else {
            values.push(part);
        }
    }
    Ok((None, json!(values).to_string()))
}

async fn page(db: &SqlitePool, mut q: Query) -> Result<Response> {
    let (key, label): (String, String) = match q.remove("after") {
        Some(cursor) => serde_json::from_slice(&URL_SAFE_NO_PAD.decode(cursor).map_err(|_| BAD)?)
            .map_err(|_| BAD)?,
        None => Default::default(),
    };
    let (prefix, keys) = filter(q.get("key"), false)?;
    let (label_prefix, labels) = filter(q.get("label"), true)?;
    let rows = sqlx::query(
        "SELECT key,label,document FROM settings WHERE (key,label)>(?,?)
        AND (instr(key,?)=1 OR key IN (SELECT value FROM json_each(?)))
        AND (instr(label,?)=1 OR label IN (SELECT value FROM json_each(?)))
        ORDER BY key,label LIMIT ?",
    )
    .bind(key)
    .bind(label)
    .bind(prefix)
    .bind(keys)
    .bind(label_prefix)
    .bind(labels)
    .bind((PAGE + 1) as i64)
    .fetch_all(db)
    .await
    .map_err(|_| INTERNAL)?;
    let mut items = Vec::new();
    for row in rows.iter().take(PAGE) {
        items.push(serde_json::from_str::<Value>(row.get("document")).map_err(|_| INTERNAL)?);
    }
    let mut data = json!({});
    data["items"] = Value::Array(items);
    let mut link = None;
    if rows.len() > PAGE {
        let last = &rows[PAGE - 1];
        let cursor = json!([last.get::<&str, _>("key"), last.get::<&str, _>("label")]);
        // The JS SDK parses the relative URL as query text, so "after" must follow another field.
        let query = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(q)
            .append_pair("after", &URL_SAFE_NO_PAD.encode(cursor.to_string()))
            .finish();
        let next = format!("/kv?{query}");
        link = Some(format!("<{next}>; rel=\"next\""));
        data["@nextLink"] = Value::String(next);
    }
    let mut result = response(&data, "application/vnd.microsoft.appconfig.kvset+json");
    if let Some(link) = link {
        result
            .headers_mut()
            .insert(header::LINK, link.parse().map_err(|_| INTERNAL)?);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::to_bytes, http::Request};
    use serde_json::Value;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn database() -> SqlitePool {
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        init(&db).await.unwrap();
        db
    }

    async fn call(
        db: &SqlitePool,
        method: &str,
        uri: &str,
        condition: Option<(&str, &str)>,
    ) -> Response {
        let mut request = Request::builder().method(method).uri(uri);
        if let Some((header, value)) = condition {
            request = request.header(header, value);
        }
        let (parts, _) = request.body(()).unwrap().into_parts();
        let body = if method == "PUT" {
            r#"{"value":null,"tags":{"env":"dev"}}"#
        } else {
            ""
        };
        handle(db, &parts, body.as_bytes()).await
    }

    async fn json_body(response: Response) -> Value {
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn invalid_api_versions_never_change_settings() {
        let db = database().await;
        let uri = "/kv/demo?api-version=1.0";
        let (parts, _) = Request::put(uri).body(()).unwrap().into_parts();
        let saved = json_body(handle(&db, &parts, br#"{"value":"original"}"#).await).await;
        assert_eq!(saved["value"], "original");
        for query in [
            "",
            "?api-version=",
            "?api-version=%20",
            "?api-version=1.0&api-version=2.0",
        ] {
            for (method, path) in [
                ("GET", "/kv"),
                ("GET", "/kv/demo"),
                ("PUT", "/kv/demo"),
                ("DELETE", "/kv/demo"),
            ] {
                let target = format!("{path}{query}");
                assert_eq!(
                    call(&db, method, &target, None).await.status(),
                    400,
                    "{method} {target}"
                );
            }
            assert_eq!(json_body(call(&db, "GET", uri, None).await).await, saved);
        }
    }

    #[tokio::test]
    async fn wildcard_conditions_protect_creates_and_updates() {
        let db = database().await;
        let uri = "/kv/demo?api-version=1.0";
        for wildcard in [r#""*""#, "*"] {
            let update = Some(("if-match", wildcard));
            let create = Some(("if-none-match", wildcard));
            assert_eq!(call(&db, "PUT", uri, update).await.status(), 412);
            let first = call(&db, "PUT", uri, create).await;
            assert_eq!(first.status(), 200);
            let original = json_body(first).await;
            assert_eq!(call(&db, "PUT", uri, create).await.status(), 412);
            assert_eq!(json_body(call(&db, "GET", uri, None).await).await, original);
            assert_eq!(call(&db, "GET", uri, create).await.status(), 304);
            assert_eq!(call(&db, "PUT", uri, update).await.status(), 200);
            assert_eq!(call(&db, "DELETE", uri, update).await.status(), 200);
        }
    }

    #[tokio::test]
    async fn rejects_invalid_decoded_keys_before_writing() {
        let db = database().await;
        for uri in [
            "/kv/rate%25?api-version=1.0",
            "/kv/%2E?api-version=1.0",
            "/kv/%2e%2e?api-version=1.0",
            "/kv/.?api-version=1.0",
            "/kv/..?api-version=1.0",
        ] {
            assert_eq!(call(&db, "PUT", uri, None).await.status(), 400, "{uri}");
        }
        let page = json_body(call(&db, "GET", "/kv?api-version=1.0", None).await).await;
        assert_eq!(page["items"], json!([]));
        assert_eq!(
            call(&db, "PUT", "/kv/app%2Ename?api-version=1.0", None)
                .await
                .status(),
            200
        );
    }

    #[tokio::test]
    async fn unsupported_reads_never_return_current_settings() {
        let db = database().await;
        assert_eq!(
            call(&db, "PUT", "/kv/demo?api-version=1.0", None)
                .await
                .status(),
            200
        );
        let past = "Mon, 01 Jan 2001 00:00:00 GMT";
        for (uri, name, value) in [
            ("/kv?api-version=1.0", "if-match", r#""stale""#),
            ("/kv/?key=demo&api-version=1.0", "if-none-match", "*"),
            ("/kv?api-version=1.0", "accept-datetime", past),
            ("/kv/demo?api-version=1.0", "accept-datetime", past),
        ] {
            let response = call(&db, "GET", uri, Some((name, value))).await;
            assert_eq!(response.status(), 501, "{uri} {name}");
        }
    }

    #[tokio::test]
    async fn unsupported_etag_list_cannot_overwrite_a_setting() {
        let db = database().await;
        let uri = "/kv/demo?api-version=1.0";
        let (mut parts, _) = Request::put(uri).body(()).unwrap().into_parts();
        let created = handle(&db, &parts, br#"{"value":"original"}"#).await;
        assert_eq!(created.status(), 200);
        let etag = created.headers()["etag"].to_str().unwrap();
        parts.headers.insert(
            header::IF_NONE_MATCH,
            format!(r#"{etag}, "other""#).parse().unwrap(),
        );
        let rejected = handle(&db, &parts, br#"{"value":"changed"}"#).await;
        assert_eq!(rejected.status(), 400);
        let current = call(&db, "GET", uri, None).await;
        assert_eq!(current.status(), 200);
        assert_eq!(current.headers()["etag"], etag);
        assert_eq!(json_body(current).await["value"], "original");
    }

    #[tokio::test]
    async fn only_one_writer_can_use_the_same_version() {
        let db = database().await;
        let uri = "/kv/app%3Afoo%2Fbar?label=dev&api-version=1.0";
        let created = call(&db, "PUT", uri, Some(("if-none-match", "*"))).await;
        assert_eq!(created.status(), 200);
        let etag = created.headers()["etag"].to_str().unwrap();
        assert_eq!(
            call(&db, "GET", uri, Some(("if-none-match", etag)))
                .await
                .status(),
            304
        );
        let write = || call(&db, "PUT", uri, Some(("if-match", etag)));
        let (a, b) = tokio::join!(write(), write());
        let mut codes = [a.status().as_u16(), b.status().as_u16()];
        codes.sort();
        assert_eq!(codes, [200, 412]);
        assert_eq!(
            call(&db, "DELETE", uri, Some(("if-match", etag)))
                .await
                .status(),
            412
        );
        let deleted = call(&db, "DELETE", uri, None).await;
        assert_eq!(deleted.status(), 200);
        let item = json_body(deleted).await;
        assert_eq!(item["key"], "app:foo/bar");
        assert_eq!(item["label"], "dev");
        assert!(item["value"].is_null());
        assert_eq!(item["tags"]["env"], "dev");
        assert_eq!(call(&db, "GET", uri, None).await.status(), 404);
        assert_eq!(call(&db, "DELETE", uri, None).await.status(), 204);
    }

    #[tokio::test]
    async fn labels_filters_and_continuations() {
        let db = database().await;
        for i in 0..101 {
            let uri = format!("/kv/key{i:03}?api-version=1.0");
            assert_eq!(call(&db, "PUT", &uri, None).await.status(), 200);
        }
        for uri in [
            "/kv/key001?label=dev&api-version=1.0",
            "/kv/Key002?api-version=1.0",
            "/kv/key003?label=Dev&api-version=1.0",
        ] {
            assert_eq!(call(&db, "PUT", uri, None).await.status(), 200);
        }
        let page = call(&db, "GET", "/kv?key=key*&label=%00&api-version=1.0", None).await;
        let link = page.headers()["link"].to_str().unwrap().to_owned();
        let first = json_body(page).await;
        assert_eq!(first["items"].as_array().unwrap().len(), 100);
        let next = first["@nextLink"].as_str().unwrap();
        assert!(link.contains(next));
        let last = json_body(call(&db, "GET", next, None).await).await;
        assert_eq!(last["items"].as_array().unwrap().len(), 1);
        assert_eq!(last["items"][0]["key"], "key100");
        assert!(last["@nextLink"].is_null());
        let exact = json_body(
            call(
                &db,
                "GET",
                "/kv?key=key001,key003&label=dev&api-version=1.0",
                None,
            )
            .await,
        )
        .await;
        assert_eq!(exact["items"].as_array().unwrap().len(), 1);
        assert_eq!(exact["items"][0]["key"], "key001");
        assert_eq!(
            call(&db, "GET", "/kv?key=*foo&api-version=1.0", None)
                .await
                .status(),
            400
        );
        assert_eq!(
            call(&db, "GET", "/kv?tags=ignored&api-version=1.0", None)
                .await
                .status(),
            400
        );
    }
}
