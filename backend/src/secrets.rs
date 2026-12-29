//! Authenticated Key Vault Secrets requests. Values never enter metadata documents.
use axum::{
    http::{Method, StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool, sqlite::SqliteRow};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

struct Error(StatusCode, &'static str);
const BAD: Error = Error(StatusCode::BAD_REQUEST, "BadParameter");
const MISSING: Error = Error(StatusCode::NOT_FOUND, "SecretNotFound");
const INTERNAL: Error = Error(StatusCode::INTERNAL_SERVER_ERROR, "InternalServerError");
type Result<T> = std::result::Result<T, Error>;

impl From<sqlx::Error> for Error {
    fn from(_: sqlx::Error) -> Self {
        INTERNAL
    }
}

pub async fn init(db: &SqlitePool) -> sqlx::Result<()> {
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS vault_secrets (
            seq INTEGER PRIMARY KEY, name TEXT NOT NULL COLLATE NOCASE,
            version TEXT NOT NULL COLLATE NOCASE UNIQUE, value TEXT NOT NULL,
            metadata TEXT NOT NULL, deleted INTEGER
        );
        CREATE INDEX IF NOT EXISTS vault_versions ON vault_secrets(name,seq);",
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn handle(db: &SqlitePool, host: &str, parts: &Parts, body: &[u8]) -> Response {
    response(dispatch(db, host, parts, body).await)
}

pub fn forbidden() -> Response {
    response(Err(Error(StatusCode::FORBIDDEN, "Forbidden")))
}

fn response(result: Result<Value>) -> Response {
    let (status, data) = match result {
        Ok(Value::Null) => return StatusCode::NO_CONTENT.into_response(),
        Ok(item) => (StatusCode::OK, item),
        Err(Error(status, code)) => (
            status,
            json!({"error":{"code":code,"message":status.canonical_reason()}}),
        ),
    };
    (
        status,
        [
            ("content-type", "application/json"),
            ("cache-control", "no-store"),
        ],
        data.to_string(),
    )
        .into_response()
}

pub(crate) fn valid(name: &str) -> bool {
    (1..=127).contains(&name.len()) && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

fn describe(
    host: &str,
    name: &str,
    version: Option<&str>,
    mut data: Value,
    deleted: Option<i64>,
) -> Value {
    let mut id = format!("https://{host}/secrets/{name}");
    if let Some(version) = version {
        id.push('/');
        id.push_str(version);
    }
    data["id"] = id.into();
    if let Some(time) = deleted {
        data["recoveryId"] = format!("https://{host}/deletedsecrets/{name}").into();
        data["deletedDate"] = time.into();
    }
    data
}

fn metadata(row: &SqliteRow) -> Result<Value> {
    serde_json::from_str(row.get("metadata")).map_err(|_| INTERNAL)
}

fn edit(data: &mut Value, body: &Value, now: i64) -> Result<()> {
    if !body.is_object() {
        return Err(BAD);
    }
    let within = |value: &Value, limit| value.as_str().is_some_and(|s| s.chars().count() <= limit);
    if let Some(tags) = body.get("tags") {
        if !tags.is_null()
            && !tags.as_object().is_some_and(|m| {
                m.len() <= 15
                    && m.iter()
                        .all(|(k, v)| k.chars().count() <= 512 && within(v, 512))
            })
        {
            return Err(BAD);
        }
        data["tags"] = tags.clone();
    }
    if let Some(content) = body.get("contentType") {
        if !content.is_null() && !within(content, 255) {
            return Err(BAD);
        }
        data["contentType"] = content.clone();
    }
    let attrs = &body["attributes"];
    if !attrs.is_null() && !attrs.is_object() {
        return Err(BAD);
    }
    if let Some(enabled) = attrs.get("enabled") {
        data["attributes"]["enabled"] = enabled.as_bool().ok_or(BAD)?.into();
    }
    for field in ["exp", "nbf"] {
        if let Some(date) = attrs.get(field) {
            if !date.is_null() && !date.is_i64() {
                return Err(BAD);
            }
            data["attributes"][field] = date.clone();
        }
    }
    data["attributes"]["updated"] = now.into();
    Ok(())
}

fn timestamp() -> Result<i64> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| INTERNAL)?
        .as_secs() as i64;
    Ok(now)
}

pub(crate) async fn seed(
    tx: &mut sqlx::SqliteConnection,
    name: &str,
    input: &Value,
) -> std::result::Result<(), StatusCode> {
    let now = timestamp().map_err(|e| e.0)?;
    insert(tx, name, input, now)
        .await
        .map(|_| ())
        .map_err(|e| e.0)
}

async fn insert(
    tx: &mut sqlx::SqliteConnection,
    name: &str,
    input: &Value,
    now: i64,
) -> Result<(String, Value)> {
    let value = input["value"]
        .as_str()
        .filter(|s| s.len() <= 25 * 1024)
        .ok_or(BAD)?;
    let version = Uuid::new_v4().simple().to_string();
    let mut data = json!({"attributes":{"created":now,"enabled":true}});
    edit(&mut data, input, now)?;
    sqlx::query("INSERT INTO vault_secrets(name,version,value,metadata) VALUES(?,?,?,?)")
        .bind(name)
        .bind(&version)
        .bind(value)
        .bind(data.to_string())
        .execute(tx)
        .await?;
    Ok((version, data))
}

async fn dispatch(db: &SqlitePool, host: &str, p: &Parts, body: &[u8]) -> Result<Value> {
    let path = p.uri.path();
    let segments: Vec<_> = path.strip_suffix('/').unwrap_or(path).split('/').collect();
    let (deleted, name, version) = match (segments.as_slice(), &p.method) {
        (["", "secrets"], &Method::GET) => return list(db, host, p, None, false).await,
        (["", "deletedsecrets"], &Method::GET) => return list(db, host, p, None, true).await,
        (["", "secrets", name, "versions"], &Method::GET) if valid(name) => {
            return list(db, host, p, Some(name), false).await;
        }
        (["", "secrets", name], &Method::GET | &Method::PUT | &Method::DELETE | &Method::PATCH) => {
            (false, *name, None)
        }
        (["", "secrets", name, version], &Method::GET | &Method::PATCH) if !version.is_empty() => {
            (false, *name, Some(*version))
        }
        (["", "deletedsecrets", name], &Method::GET | &Method::DELETE) => (true, *name, None),
        (["", "deletedsecrets", name, "recover"], &Method::POST) => (true, *name, None),
        _ => return Err(BAD),
    };
    let mut query = form_urlencoded::parse(p.uri.query().unwrap_or_default().as_bytes());
    if !valid(name)
        || !matches!(query.next(), Some((k,v)) if k == "api-version" && !v.trim().is_empty())
        || query.next().is_some()
    {
        return Err(BAD);
    }

    let mut tx = db
        .begin_with(if p.method == Method::GET {
            "BEGIN"
        } else {
            "BEGIN IMMEDIATE"
        })
        .await?;
    let query = match version {
        Some(version) => sqlx::query("SELECT * FROM vault_secrets WHERE name=? AND version=?")
            .bind(name)
            .bind(version),
        None => sqlx::query("SELECT * FROM vault_secrets WHERE name=? ORDER BY seq DESC LIMIT 1")
            .bind(name),
    };
    let row = query.fetch_optional(&mut *tx).await?;
    let now = timestamp()?;
    if p.method == Method::PUT {
        let name = match &row {
            Some(row) if row.get::<Option<i64>, _>("deleted").is_some() => {
                return Err(Error(StatusCode::CONFLICT, "Conflict"));
            }
            Some(row) => row.get("name"),
            None => name,
        };
        let input: Value = serde_json::from_slice(body).map_err(|_| BAD)?;
        let (version, mut data) = insert(&mut tx, name, &input, now).await?;
        tx.commit().await?;
        data["value"] = input["value"].clone();
        return Ok(describe(host, name, Some(&version), data, None));
    }

    let row = row.ok_or(MISSING)?;
    let mut date: Option<i64> = row.get("deleted");
    if date.is_some() != deleted {
        return Err(MISSING);
    }
    let name: &str = row.get("name");
    let version: &str = row.get("version");
    let mut data = metadata(&row)?;
    match p.method {
        Method::GET if !deleted => {
            if data["attributes"]["enabled"] == false {
                return Err(Error(StatusCode::FORBIDDEN, "Forbidden"));
            }
            data["value"] = row.get::<String, _>("value").into();
        }
        Method::PATCH => {
            let input: Value = serde_json::from_slice(body).map_err(|_| BAD)?;
            if input.get("value").is_some() {
                return Err(BAD);
            }
            edit(&mut data, &input, now)?;
            sqlx::query("UPDATE vault_secrets SET metadata=? WHERE version=?")
                .bind(data.to_string())
                .bind(version)
                .execute(&mut *tx)
                .await?;
        }
        Method::DELETE if deleted => {
            sqlx::query("DELETE FROM vault_secrets WHERE name=?")
                .bind(name)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(Value::Null);
        }
        Method::DELETE | Method::POST => {
            date = (p.method == Method::DELETE).then_some(now);
            sqlx::query("UPDATE vault_secrets SET deleted=? WHERE name=?")
                .bind(date)
                .bind(name)
                .execute(&mut *tx)
                .await?;
        }
        _ => (),
    }
    tx.commit().await?;
    Ok(describe(host, name, Some(version), data, date))
}

async fn list(
    db: &SqlitePool,
    host: &str,
    p: &Parts,
    name: Option<&str>,
    deleted: bool,
) -> Result<Value> {
    let mut limit = 25;
    let mut api = None;
    let mut after = String::new();
    for (k, v) in form_urlencoded::parse(p.uri.query().unwrap_or_default().as_bytes()) {
        match k.as_ref() {
            "api-version" if api.is_none() && !v.trim().is_empty() => api = Some(v),
            "maxresults" => limit = v.parse::<usize>().map_err(|_| BAD)?,
            "$skiptoken" => after = v.into_owned(),
            _ => return Err(BAD),
        }
    }
    let api = api.ok_or(BAD)?;
    if !(1..=25).contains(&limit) {
        return Err(BAD);
    }
    let rows = if let Some(name) = name {
        let seq = if after.is_empty() {
            i64::MAX
        } else {
            after.parse().map_err(|_| BAD)?
        };
        let rows = sqlx::query(
            "SELECT seq,name,version,metadata,deleted FROM vault_secrets
            WHERE name=? AND deleted IS NULL AND seq<? ORDER BY seq DESC LIMIT ?",
        )
        .bind(name)
        .bind(seq)
        .bind((limit + 1) as i64)
        .fetch_all(db)
        .await?;
        if rows.is_empty() && after.is_empty() {
            return Err(MISSING);
        }
        rows
    } else {
        sqlx::query(
            "SELECT name,metadata,deleted FROM vault_secrets
            WHERE seq IN (
                SELECT MAX(seq) FROM vault_secrets
                WHERE name>? AND (deleted IS NOT NULL)=?
                GROUP BY name ORDER BY name LIMIT ?
            ) ORDER BY name",
        )
        .bind(&after)
        .bind(deleted)
        .bind((limit + 1) as i64)
        .fetch_all(db)
        .await?
    };
    let mut items = Vec::new();
    for row in rows.iter().take(limit) {
        items.push(describe(
            host,
            row.get("name"),
            name.map(|_| row.get("version")),
            metadata(row)?,
            row.get("deleted"),
        ));
    }
    let mut page = json!({"value":items});
    if rows.len() > limit {
        let last = &rows[limit - 1];
        let token = if name.is_some() {
            last.get::<i64, _>("seq").to_string()
        } else {
            last.get("name")
        };
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("api-version", &api)
            .append_pair("maxresults", &limit.to_string())
            .append_pair("$skiptoken", &token)
            .finish();
        page["nextLink"] = format!("https://{host}{}?{query}", p.uri.path()).into();
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::to_bytes, http::Request};
    use serde_json::{Value, json};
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

    async fn call(db: &SqlitePool, method: &str, path: &str, data: Value, status: u16) -> Value {
        if path.contains('?') {
            return raw(db, method, path, data, status).await;
        }
        raw(db, method, &format!("{path}?api-version=7.4"), data, status).await
    }

    async fn raw(db: &SqlitePool, method: &str, path: &str, data: Value, status: u16) -> Value {
        let (parts, _) = Request::builder()
            .method(method)
            .uri(path)
            .body(())
            .unwrap()
            .into_parts();
        let body = if data.is_null() {
            String::new()
        } else {
            data.to_string()
        };
        let response = handle(db, "127.0.0.1:4443", &parts, body.as_bytes()).await;
        assert_eq!(response.status(), status, "{method} {path}");
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        if status == 204 {
            assert!(bytes.is_empty());
            return Value::Null;
        }
        let result: Value = serde_json::from_slice(&bytes).unwrap();
        if status >= 400 {
            assert!(result["error"]["code"].is_string());
        }
        result
    }

    #[tokio::test]
    async fn metadata_limits_apply_to_create_and_update() {
        let db = database().await;
        let name = "/secrets/meta";
        let mut tags = json!({});
        for i in 0..15 {
            tags[format!("{i:0512}")] = json!("é".repeat(512));
        }
        let valid = json!({"value":"ok","tags":tags,"contentType":"é".repeat(255)});
        let stored = call(&db, "PUT", name, valid, 200).await;
        tags["extra"] = json!("too many");
        for mut input in [
            json!({"tags":tags}),
            json!({"tags":{("a".repeat(513)):"x"}}),
            json!({"tags":{"a":"x".repeat(513)}}),
            json!({"contentType":"x".repeat(256)}),
        ] {
            call(&db, "PATCH", name, input.clone(), 400).await;
            input["value"] = json!("invalid");
            call(&db, "PUT", name, input, 400).await;
        }
        assert_eq!(call(&db, "GET", name, Value::Null, 200).await, stored);
    }

    #[tokio::test]
    async fn api_version_is_required_before_dispatch() {
        let db = database().await;
        let name = "/secrets/demo";
        for query in ["", "?api-version=", "?api-version=%20"] {
            let path = format!("{name}{query}");
            raw(&db, "PUT", &path, json!({"value":"invalid"}), 400).await;
            raw(&db, "GET", &format!("/secrets{query}"), Value::Null, 400).await;
        }
        call(&db, "GET", name, Value::Null, 404).await;
    }

    #[tokio::test]
    async fn invalid_inputs_cannot_change_the_latest_version() {
        let db = database().await;
        let name = "/secrets/limits";
        let value = json!({"value":"x".repeat(25 * 1024)});
        let stored = call(&db, "PUT", name, value.clone(), 200).await;
        call(&db, "PUT", "/secrets/not_valid", value, 400).await;
        call(
            &db,
            "PUT",
            name,
            json!({"value":"x".repeat(25 * 1024 + 1)}),
            400,
        )
        .await;
        call(&db, "PATCH", name, json!({"value":"different"}), 400).await;
        call(
            &db,
            "GET",
            "/secrets?maxresults=26&api-version=7.4",
            Value::Null,
            400,
        )
        .await;
        let id = stored["id"].as_str().unwrap();
        let version = id.rsplit('/').next().unwrap().to_ascii_uppercase();
        let exact = format!("{name}/{version}");
        let wrong_name = format!("/secrets/other/{version}");
        call(&db, "GET", &wrong_name, Value::Null, 404).await;
        assert_eq!(call(&db, "GET", &exact, Value::Null, 200).await, stored);
        assert_eq!(call(&db, "GET", name, Value::Null, 200).await, stored);
    }

    #[tokio::test]
    async fn versions_and_metadata() {
        let db = database().await;
        let name = "/secrets/Example";
        let first = call(
            &db,
            "PUT",
            name,
            json!({"value":"first","tags":{"env":"dev"}}),
            200,
        )
        .await;
        let id = first["id"].as_str().unwrap();
        let second = call(
            &db,
            "PUT",
            "/secrets/example",
            json!({"value":"second"}),
            200,
        )
        .await;
        assert_ne!(first["id"], second["id"]);
        assert_eq!(
            call(&db, "GET", "/secrets/EXAMPLE/", Value::Null, 200).await,
            second
        );
        let patch = json!({"attributes":{"enabled":false,"exp":1},"contentType":"text/plain"});
        let updated = call(&db, "PATCH", id, patch, 200).await;
        assert!(updated.get("value").is_none());
        assert_eq!(updated["tags"], first["tags"]);
        call(&db, "GET", id, Value::Null, 403).await;
        call(
            &db,
            "PATCH",
            id,
            json!({"attributes":{"enabled":true}}),
            200,
        )
        .await;
        let old = call(&db, "GET", id, Value::Null, 200).await;
        assert_eq!(old["attributes"]["exp"], 1);
        assert_eq!(old["value"], "first");
        let page = call(
            &db,
            "GET",
            "/secrets/example/versions?maxresults=1&api-version=7.5",
            Value::Null,
            200,
        )
        .await;
        assert_eq!(page["value"][0]["id"], second["id"]);
        assert!(page["value"][0].get("value").is_none());
        let next = page["nextLink"].as_str().unwrap();
        assert!(next.starts_with("https://127.0.0.1:4443/"));
        assert!(next.contains("api-version=7.5"));
        let page = call(&db, "GET", next, Value::Null, 200).await;
        assert_eq!(page["value"][0]["id"], id);
        assert!(page["nextLink"].is_null());
    }

    #[tokio::test]
    async fn delete_recover_and_purge_all_versions() {
        let db = database().await;
        let name = "/secrets/One";
        let deleted = "/deletedsecrets/one";
        for path in [name, name, "/secrets/Two"] {
            call(&db, "PUT", path, json!({"value":"private"}), 200).await;
        }
        let page = call(
            &db,
            "GET",
            "/secrets?maxresults=1&api-version=7.4",
            Value::Null,
            200,
        )
        .await;
        assert_eq!(page["value"][0]["id"], "https://127.0.0.1:4443/secrets/One");
        let next = call(
            &db,
            "GET",
            page["nextLink"].as_str().unwrap(),
            Value::Null,
            200,
        )
        .await;
        assert_eq!(next["value"][0]["id"], "https://127.0.0.1:4443/secrets/Two");
        let item = call(&db, "DELETE", name, Value::Null, 200).await;
        assert!(item.get("value").is_none());
        assert_eq!(
            item["recoveryId"],
            "https://127.0.0.1:4443/deletedsecrets/One"
        );
        call(&db, "GET", name, Value::Null, 404).await;
        call(&db, "PUT", name, json!({"value":"new"}), 409).await;
        let list = call(&db, "GET", "/deletedsecrets", Value::Null, 200).await;
        assert_eq!(list["value"].as_array().unwrap().len(), 1);
        assert!(!list.to_string().contains("private"));
        call(&db, "POST", "/deletedsecrets/ONE/recover", Value::Null, 200).await;
        let versions = call(&db, "GET", "/secrets/One/versions", Value::Null, 200).await;
        assert_eq!(versions["value"].as_array().unwrap().len(), 2);
        call(&db, "DELETE", name, Value::Null, 200).await;
        call(&db, "DELETE", deleted, Value::Null, 204).await;
        call(&db, "GET", deleted, Value::Null, 404).await;
        call(&db, "PUT", name, json!({"value":"new"}), 200).await;
    }
}
