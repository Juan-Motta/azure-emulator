//! Name-based Cosmos DB Gateway resources, point operations and queries.
mod documents;
mod gateway;
mod query;

use axum::{
    Router,
    body::{Body, HttpBody},
    extract::{Request, State},
    http::{Method, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use sqlx::{SqliteConnection, SqlitePool};
use uuid::Uuid;

const RESOURCE_LIMIT: usize = 64 * 1024;
const BAD: StatusCode = StatusCode::BAD_REQUEST;
const MISSING: StatusCode = StatusCode::NOT_FOUND;
const INTERNAL: StatusCode = StatusCode::INTERNAL_SERVER_ERROR;
type Result<T> = std::result::Result<T, StatusCode>;

pub async fn init(db: &SqlitePool) -> sqlx::Result<()> {
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS cosmos_databases (
            id TEXT PRIMARY KEY, body TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS cosmos_containers (
            db TEXT NOT NULL REFERENCES cosmos_databases(id) ON DELETE CASCADE,
            id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(db,id)
        );
        CREATE INDEX IF NOT EXISTS cosmos_container_rid
            ON cosmos_containers(json_extract(body,'$._rid'));
        CREATE TABLE IF NOT EXISTS cosmos_documents (
            db TEXT NOT NULL, container TEXT NOT NULL, pk TEXT NOT NULL,
            id TEXT NOT NULL, body TEXT NOT NULL,
            PRIMARY KEY(db,container,pk,id),
            FOREIGN KEY(db,container) REFERENCES cosmos_containers(db,id) ON DELETE CASCADE
        );",
    )
    .execute(db)
    .await?;
    Ok(())
}

pub fn router(db: SqlitePool, host: String) -> Router {
    Router::new().fallback(move |req: Request| async move {
        if req.uri().path() == "/" {
            return gateway::account(State(host), req).await;
        }
        let (parts, body) = req.into_parts();
        handle(&db, &host, parts, body).await
    })
}

#[derive(Clone)]
struct PortalRequest;

// Only the portal requires a parent version. Check it under the same write lock as the insert.
fn check_parent(p: &Parts, rid: &str) -> Result<()> {
    if p.extensions.get::<PortalRequest>().is_none() {
        return Ok(());
    }
    let mut headers = p.headers.get_all("x-azemu-parent-rid").iter();
    let expected = headers.next().ok_or(BAD)?;
    if expected.is_empty() || headers.next().is_some() {
        return Err(BAD);
    }
    if expected != rid {
        return Err(StatusCode::PRECONDITION_FAILED);
    }
    Ok(())
}

pub async fn from_portal(db: &SqlitePool, host: &str, req: Request) -> Result<Response> {
    use hmac::Mac;
    let (mut parts, body) = req.into_parts();
    parts.extensions.insert(PortalRequest);
    if !matches!(
        parts.method,
        Method::GET | Method::POST | Method::PUT | Method::DELETE
    ) {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    if parts.uri.query().is_some() {
        return Err(BAD);
    }
    let path = parts.uri.path().strip_prefix("/api/cosmos").ok_or(BAD)?;
    parts.uri = path.parse().map_err(|_| BAD)?;
    // Resource paths alternate type and ID. Sign the parent of a feed, or the whole point link.
    let path = parts
        .uri
        .path()
        .trim_end_matches('/')
        .strip_prefix('/')
        .ok_or(BAD)?;
    let segments: Vec<_> = path.split('/').collect();
    let kind = match segments.as_slice() {
        ["dbs"] | ["dbs", _] => "dbs",
        ["dbs", _, "colls"] | ["dbs", _, "colls", _] => "colls",
        ["dbs", _, "colls", _, "docs"] | ["dbs", _, "colls", _, "docs", _] => "docs",
        _ => return Err(MISSING),
    };
    let link = if segments.len() % 2 == 1 {
        path.rsplit_once('/').map_or("", |(parent, _)| parent)
    } else {
        path
    };
    let link = percent_decode_str(link).decode_utf8().map_err(|_| BAD)?;
    let date = httpdate::fmt_http_date(std::time::SystemTime::now());
    let signature = STANDARD.encode(
        gateway::mac(&parts, kind, &link, &date)
            .finalize()
            .into_bytes(),
    );
    parts
        .headers
        .insert(header::HOST, host.parse().map_err(|_| INTERNAL)?);
    parts
        .headers
        .insert("x-ms-version", "2018-12-31".parse().unwrap());
    parts.headers.insert("x-ms-date", date.parse().unwrap());
    parts.headers.insert(
        header::AUTHORIZATION,
        format!("type=master&ver=1.0&sig={signature}")
            .parse()
            .unwrap(),
    );
    Ok(handle(db, host, parts, body).await)
}

async fn handle(db: &SqlitePool, host: &str, parts: Parts, mut body: Body) -> Response {
    let result = dispatch(db, host, &parts, &mut body).await;
    let mut response = gateway::respond(&parts, result);
    if !body.is_end_stream()
        || matches!(
            response.status(),
            StatusCode::REQUEST_TIMEOUT | StatusCode::PAYLOAD_TOO_LARGE
        )
    {
        response
            .headers_mut()
            .insert(header::CONNECTION, "close".parse().unwrap());
    }
    response
}

fn valid_id(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
        && id.chars().count() <= 255
        && !id.contains(['/', '\\', '?', '#'])
        && !id.chars().any(char::is_control)
}

fn decode(value: &str) -> Result<String> {
    let id = percent_decode_str(value).decode_utf8().map_err(|_| BAD)?;
    if !valid_id(&id) {
        return Err(BAD);
    }
    Ok(id.into_owned())
}

async fn dispatch(db: &SqlitePool, host: &str, p: &Parts, body: &mut Body) -> Result<Response> {
    let path = p.uri.path().strip_suffix('/').unwrap_or(p.uri.path());
    let segments: Vec<_> = path.split('/').collect();
    let (parent, id) = match segments.as_slice() {
        ["", "dbs", database, "colls", container, "pkranges"] => {
            return documents::ranges(db, host, p, database, container).await;
        }
        ["", "dbs", database, "colls", container, "docs", rest @ ..] => {
            return documents::dispatch(db, host, p, body, database, container, rest).await;
        }
        ["", "dbs"] => (None, None),
        ["", "dbs", id] => (None, Some(*id)),
        ["", "dbs", db, "colls"] => (Some(*db), None),
        ["", "dbs", db, "colls", id] => (Some(*db), Some(*id)),
        _ => return Err(StatusCode::NOT_IMPLEMENTED),
    };
    let parent = parent.map(decode).transpose()?;
    let id = id.map(decode).transpose()?;
    let kind = if parent.is_some() { "colls" } else { "dbs" };
    // Feed requests sign the parent; point requests sign the full name.
    let link = match (&parent, &id) {
        (None, None) => String::new(),
        (None, Some(id)) => format!("dbs/{id}"),
        (Some(db), None) => format!("dbs/{db}"),
        (Some(db), Some(id)) => format!("dbs/{db}/colls/{id}"),
    };
    gateway::authorize(host, p, kind, &link)?;

    let create = match (&p.method, id.is_some()) {
        (&Method::POST, false) => true,
        (&Method::GET, _) | (&Method::DELETE, true) => false,
        _ => return Err(StatusCode::METHOD_NOT_ALLOWED),
    };
    let (input, mut tx) = begin(db, p, body, id.is_some(), RESOURCE_LIMIT).await?;
    let parent = parent.as_deref();
    let parent_rid: String = if let Some(db_id) = parent {
        sqlx::query_scalar("SELECT json_extract(body,'$._rid') FROM cosmos_databases WHERE id=?")
            .bind(db_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| INTERNAL)?
            .ok_or(MISSING)?
    } else {
        String::new()
    };

    let response = if create {
        if parent.is_some() {
            check_parent(p, &parent_rid)?;
        }
        let value = insert_resource(&mut tx, parent, &parent_rid, &input).await?;
        item(StatusCode::CREATED, value)?
    } else if let Some(id) = id {
        point(&mut tx, p, parent, &id).await?
    } else {
        page(&mut tx, p, parent, &parent_rid).await?
    };
    tx.commit().await.map_err(|_| INTERNAL)?;
    Ok(response)
}

async fn insert_resource(
    tx: &mut sqlx::SqliteConnection,
    parent: Option<&str>,
    parent_rid: &str,
    input: &Value,
) -> Result<Value> {
    let id = input["id"].as_str().filter(|s| valid_id(s)).ok_or(BAD)?;
    let value = resource(parent_rid, id, input)?;
    let insert = if let Some(db_id) = parent {
        sqlx::query("INSERT INTO cosmos_containers(db,id,body) VALUES(?,?,?)").bind(db_id)
    } else {
        sqlx::query("INSERT INTO cosmos_databases(id,body) VALUES(?,?)")
    };
    insert
        .bind(id)
        .bind(value.to_string())
        .execute(tx)
        .await
        .map_err(|e| {
            if e.as_database_error()
                .is_some_and(|e| e.is_unique_violation())
            {
                StatusCode::CONFLICT
            } else {
                INTERNAL
            }
        })?;
    Ok(value)
}

pub(crate) async fn seed_database(tx: &mut sqlx::SqliteConnection, id: &str) -> Result<Value> {
    insert_resource(tx, None, "", &json!({"id": id})).await
}

pub(crate) async fn seed_container(
    tx: &mut sqlx::SqliteConnection,
    db: &Value,
    id: &str,
    path: &str,
) -> Result<Value> {
    if id.len() + path.len() > RESOURCE_LIMIT {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let input = json!({"id": id, "partitionKey": {"paths": [path], "kind": "Hash", "version": 2}});
    if input.to_string().len() > RESOURCE_LIMIT {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    insert_resource(
        tx,
        Some(db["id"].as_str().ok_or(INTERNAL)?),
        db["_rid"].as_str().ok_or(INTERNAL)?,
        &input,
    )
    .await
}

pub(crate) use documents::seed_document;

async fn begin<'a>(
    db: &'a SqlitePool,
    p: &Parts,
    body: &mut Body,
    conditional: bool,
    limit: usize,
) -> Result<(Value, sqlx::Transaction<'a, sqlx::Sqlite>)> {
    if p.headers.contains_key("x-ms-documentdb-isquery")
        || p.headers.contains_key("x-ms-cosmos-is-query-plan-request")
    {
        return Err(StatusCode::NOT_IMPLEMENTED);
    }
    for name in [header::IF_MATCH, header::IF_NONE_MATCH] {
        if p.headers.contains_key(&name)
            && (!conditional || p.headers.get_all(name).iter().count() > 1)
        {
            return Err(BAD);
        }
    }
    let input: Value = if matches!(p.method, Method::POST | Method::PUT) {
        let bytes = crate::storage::read_body(body, limit)
            .await
            .map_err(|e| e.0)?;
        serde_json::from_slice(&bytes).map_err(|_| BAD)?
    } else {
        Value::Null
    };

    let tx = db
        .begin_with(if p.method == Method::GET {
            "BEGIN"
        } else {
            "BEGIN IMMEDIATE"
        })
        .await
        .map_err(|_| INTERNAL)?;
    Ok((input, tx))
}

fn matches_etag(tags: &str, etag: &str, allow_weak: bool) -> Result<bool> {
    let mut rest = tags.trim();
    if rest == "*" {
        return Ok(true);
    }
    let mut found = false;
    loop {
        let weak = rest.starts_with("W/");
        let tag = rest.strip_prefix("W/").unwrap_or(rest);
        // Commas inside quoted tags are data. Validate the full list before a delete.
        let (opaque, tail) = tag
            .strip_prefix('"')
            .and_then(|s| s.split_once('"'))
            .ok_or(BAD)?;
        if opaque.bytes().any(|b| b <= b' ' || b == 127) {
            return Err(BAD);
        }
        found |= (allow_weak || !weak) && opaque == etag.trim_matches('"');
        let tail = tail.trim_start();
        if tail.is_empty() {
            return Ok(found);
        }
        rest = tail.strip_prefix(',').ok_or(BAD)?.trim_start();
    }
}

fn preconditions(p: &Parts, etag: &str) -> Result<Option<Response>> {
    if let Some(tags) = p.headers.get(header::IF_MATCH)
        && !matches_etag(tags.to_str().map_err(|_| BAD)?, etag, false)?
    {
        return Err(StatusCode::PRECONDITION_FAILED);
    }
    if let Some(tags) = p.headers.get(header::IF_NONE_MATCH)
        && matches_etag(tags.to_str().map_err(|_| BAD)?, etag, true)?
    {
        if p.method == Method::GET {
            return Ok(Some(
                (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response(),
            ));
        }
        return Err(StatusCode::PRECONDITION_FAILED);
    }
    Ok(None)
}

async fn point(
    conn: &mut SqliteConnection,
    p: &Parts,
    parent: Option<&str>,
    id: &str,
) -> Result<Response> {
    let select = if let Some(db_id) = parent {
        sqlx::query_scalar("SELECT body FROM cosmos_containers WHERE db=? AND id=?").bind(db_id)
    } else {
        sqlx::query_scalar("SELECT body FROM cosmos_databases WHERE id=?")
    };
    let raw: String = select
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(|_| INTERNAL)?
        .ok_or(MISSING)?;
    let value: Value = serde_json::from_str(&raw).map_err(|_| INTERNAL)?;
    if let Some(response) = preconditions(p, value["_etag"].as_str().ok_or(INTERNAL)?)? {
        return Ok(response);
    }
    if p.method == Method::DELETE {
        let delete = if let Some(db_id) = parent {
            sqlx::query("DELETE FROM cosmos_containers WHERE db=? AND id=?").bind(db_id)
        } else {
            sqlx::query("DELETE FROM cosmos_databases WHERE id=?")
        };
        delete
            .bind(id)
            .execute(&mut *conn)
            .await
            .map_err(|_| INTERNAL)?;
        Ok(StatusCode::NO_CONTENT.into_response())
    } else {
        item(StatusCode::OK, value)
    }
}

fn page_size(p: &Parts) -> Result<i64> {
    let mut limit = 100;
    if let Some(count) = p.headers.get("x-ms-max-item-count") {
        match count
            .to_str()
            .map_err(|_| BAD)?
            .parse::<i64>()
            .map_err(|_| BAD)?
        {
            -1 => (),
            n if n > 0 => limit = n.min(limit),
            _ => return Err(BAD),
        }
    }
    Ok(limit)
}

async fn page(
    conn: &mut SqliteConnection,
    p: &Parts,
    parent: Option<&str>,
    parent_rid: &str,
) -> Result<Response> {
    let limit = page_size(p)?;
    let mut after = String::new();
    if let Some(token) = p.headers.get("x-ms-continuation") {
        let bytes = URL_SAFE_NO_PAD.decode(token.as_bytes()).map_err(|_| BAD)?;
        let (scope, id): (String, String) = serde_json::from_slice(&bytes).map_err(|_| BAD)?;
        if scope != parent_rid || !valid_id(&id) {
            return Err(BAD);
        }
        after = id;
    }
    let select = if let Some(db_id) = parent {
        sqlx::query_scalar(
            "SELECT body FROM cosmos_containers WHERE db=? AND id>? ORDER BY id LIMIT ?",
        )
        .bind(db_id)
    } else {
        sqlx::query_scalar("SELECT body FROM cosmos_databases WHERE id>? ORDER BY id LIMIT ?")
    };
    let mut rows: Vec<String> = select
        .bind(after)
        .bind(limit + 1)
        .fetch_all(conn)
        .await
        .map_err(|_| INTERNAL)?;
    let more = rows.len() > limit as usize;
    if more {
        rows.pop();
    }
    let items = rows
        .iter()
        .map(|s| serde_json::from_str(s))
        .collect::<serde_json::Result<Vec<Value>>>()
        .map_err(|_| INTERNAL)?;
    let count = items.len();
    let field = if parent.is_some() {
        "DocumentCollections"
    } else {
        "Databases"
    };
    let token = if more {
        let id = items[count - 1]["id"].as_str().ok_or(INTERNAL)?;
        Some(URL_SAFE_NO_PAD.encode(json!([parent_rid, id]).to_string()))
    } else {
        None
    };
    let response = gateway::json_response(
        StatusCode::OK,
        json!({"_rid":parent_rid,"_count":count,(field):Value::Array(items)}),
    );
    feed_headers(response, count, token)
}

fn feed_headers(mut response: Response, count: usize, token: Option<String>) -> Result<Response> {
    response
        .headers_mut()
        .insert("x-ms-item-count", count.into());
    if let Some(token) = token {
        response
            .headers_mut()
            .insert("x-ms-continuation", token.parse().unwrap());
    }
    Ok(response)
}

fn item(status: StatusCode, value: Value) -> Result<Response> {
    let etag = value["_etag"]
        .as_str()
        .ok_or(INTERNAL)?
        .parse()
        .map_err(|_| INTERNAL)?;
    let mut response = gateway::json_response(status, value);
    response.headers_mut().insert(header::ETAG, etag);
    Ok(response)
}

fn stamp(value: &mut Value) {
    value["_etag"] = format!(r#""{}""#, Uuid::new_v4()).into();
    value["_ts"] = chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now())
        .timestamp()
        .into();
}

fn partition_path(pk: &Value) -> Result<&str> {
    let [path] = pk["paths"].as_array().ok_or(BAD)?.as_slice() else {
        return Err(BAD);
    };
    let path = path.as_str().and_then(|s| s.strip_prefix('/')).ok_or(BAD)?;
    let root = path.split('/').next().ok_or(BAD)?;
    if matches!(root, "_etag" | "_rid" | "_ts" | "_self" | "_attachments")
        || path.split('/').any(str::is_empty)
        || pk.get("kind").is_some_and(|v| v != "Hash")
        || pk.get("version").is_some_and(|v| v != 1 && v != 2)
    {
        return Err(BAD);
    }
    Ok(path)
}

fn resource(parent: &str, id: &str, input: &Value) -> Result<Value> {
    // A container RID extends its four-byte database RID with a collection marker.
    let mut bytes = STANDARD
        .decode(parent.replace('-', "/"))
        .map_err(|_| INTERNAL)?;
    bytes.extend_from_slice(&Uuid::new_v4().as_bytes()[..4]);
    if !parent.is_empty() {
        bytes[4] |= 0x80;
    }
    let rid = STANDARD.encode(bytes).replace('/', "-");
    let mut data = json!({"id": id, "_rid": rid});
    stamp(&mut data);
    if parent.is_empty() {
        data["_self"] = format!("dbs/{rid}/").into();
        data["_colls"] = "colls/".into();
        data["_users"] = "users/".into();
    } else {
        let pk = &input["partitionKey"];
        partition_path(pk)?;
        data["_self"] = format!("dbs/{parent}/colls/{rid}/").into();
        data["_docs"] = "docs/".into();
        data["partitionKey"] = pk.clone();
        data["partitionKey"]["kind"] = "Hash".into();
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    use sqlx::sqlite::SqlitePoolOptions;

    const HOST: &str = "127.0.0.1:8081";

    fn signed(method: &str, path: &str, kind: &str, link: &str) -> Parts {
        let date = httpdate::fmt_http_date(std::time::SystemTime::now());
        let mut mac = Hmac::<Sha256>::new_from_slice(b"0123456789abcdef0123456789abcdef").unwrap();
        mac.update(
            format!(
                "{}\n{kind}\n{link}\n{}\n\n",
                method.to_lowercase(),
                date.to_lowercase()
            )
            .as_bytes(),
        );
        let sig = STANDARD.encode(mac.finalize().into_bytes());
        Request::builder()
            .method(method)
            .uri(path)
            .header("host", HOST)
            .header("x-ms-date", date)
            .header("x-ms-version", "2020-07-15")
            .header("authorization", format!("type=master&ver=1.0&sig={sig}"))
            .body(())
            .unwrap()
            .into_parts()
            .0
    }

    async fn query_fixture() -> (SqlitePool, Parts) {
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        init(&db).await.unwrap();
        let path = "/dbs/Store/colls/Orders/docs";
        let link = "dbs/Store/colls/Orders";
        for (url, kind, parent, value) in [
            ("/dbs", "dbs", "", json!({"id":"Store"})),
            (
                "/dbs/Store/colls",
                "colls",
                "dbs/Store",
                json!({"id":"Orders","partitionKey":{"paths":["/tenant"]}}),
            ),
            (path, "docs", link, json!({"id":"a","tenant":1})),
            (path, "docs", link, json!({"id":"b","tenant":1})),
            (path, "docs", link, json!({"id":"c","tenant":1})),
        ] {
            let mut req = signed("POST", url, kind, parent);
            if kind == "docs" {
                req.headers
                    .insert("x-ms-documentdb-partitionkey", "[1]".parse().unwrap());
            }
            dispatch(&db, HOST, &req, &mut Body::from(value.to_string()))
                .await
                .unwrap();
        }
        let mut req = signed("POST", path, "docs", link);
        req.headers.insert(
            header::CONTENT_TYPE,
            "application/query+json".parse().unwrap(),
        );
        req.headers
            .insert("x-ms-documentdb-isquery", "true".parse().unwrap());
        (db, req)
    }

    #[tokio::test]
    async fn equality_prunes_unrelated_partitions_even_when_cross_partition_is_enabled() {
        let (db, mut req) = query_fixture().await;
        // This sentinel makes any attempt to decode an unrelated row observable.
        sqlx::query("INSERT INTO cosmos_documents VALUES('Store','Orders','2','d','invalid')")
            .execute(&db)
            .await
            .unwrap();
        req.headers.insert(
            "x-ms-documentdb-query-enablecrosspartition",
            "true".parse().unwrap(),
        );
        let query = || {
            Body::from(
                r#"{"query":"SELECT * FROM c WHERE c.tenant = @t","parameters":[{"name":"@t","value":1}]}"#,
            )
        };
        let page = dispatch(&db, HOST, &req, &mut query()).await.unwrap();
        assert_eq!(page.headers()["x-ms-item-count"], "3");
        req.headers
            .insert("x-ms-documentdb-partitionkey", "[3]".parse().unwrap());
        let page = dispatch(&db, HOST, &req, &mut query()).await.unwrap();
        assert_eq!(page.headers()["x-ms-item-count"], "0");
    }

    #[tokio::test]
    async fn query_pages_budget_serialized_projections_and_resume_without_skips() {
        let (db, mut req) = query_fixture().await;
        req.headers
            .insert("x-ms-documentdb-partitionkey", "[1]".parse().unwrap());
        let text = "x".repeat(1_500_000);
        for id in ["a", "b", "c"] {
            let doc = json!({"id":id,"tenant":1,"profile":{"bio":{"text":text}}});
            sqlx::query("UPDATE cosmos_documents SET body=? WHERE id=?")
                .bind(doc.to_string())
                .bind(id)
                .execute(&db)
                .await
                .unwrap();
        }
        let query = || Body::from(r#"{"query":"SELECT c.id, c.profile, c.profile.bio FROM c"}"#);
        let mut ids = Vec::new();
        for _ in 0..3 {
            let page = dispatch(&db, HOST, &req, &mut query()).await.unwrap();
            let next = page.headers().get("x-ms-continuation").cloned();
            let body = axum::body::to_bytes(page.into_body(), 4 * 1024 * 1024)
                .await
                .unwrap();
            let result: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(result["_count"], 1);
            ids.push(result["Documents"][0]["id"].clone());
            assert_eq!(next.is_some(), ids.len() < 3);
            let Some(token) = next else { break };
            req.headers.insert("x-ms-continuation", token);
        }
        assert_eq!(ids, ["a", "b", "c"]);
        req.headers.remove("x-ms-continuation");
        let mut oversized =
            Body::from(r#"{"query":"SELECT c.profile, c.profile.bio, c.profile.bio.text FROM c"}"#);
        assert_eq!(
            dispatch(&db, HOST, &req, &mut oversized).await.unwrap_err(),
            413
        );
        let mut small = Body::from(r#"{"query":"SELECT VALUE c.id FROM c"}"#);
        let page = dispatch(&db, HOST, &req, &mut small).await.unwrap();
        assert_eq!(page.headers()["x-ms-item-count"], "3");
        assert!(!page.headers().contains_key("x-ms-continuation"));
    }

    #[tokio::test]
    async fn query_scope_and_continuation_are_read_only() {
        let (db, mut req) = query_fixture().await;
        let path = "/dbs/Store/colls/Orders/docs";
        req.headers.remove("x-ms-documentdb-isquery");
        let pk = "x-ms-documentdb-partitionkey";
        let marker = "x-ms-continuation";
        req.headers.insert(pk, "[1]".parse().unwrap());
        req.headers.insert(
            header::CONTENT_TYPE,
            "application/query+json; charset=utf-8".parse().unwrap(),
        );
        let doc = r#"{"id":"never","tenant":1}"#;
        assert_eq!(
            dispatch(&db, HOST, &req, &mut Body::from(doc))
                .await
                .unwrap_err(),
            BAD
        );
        req.headers.insert(
            header::CONTENT_TYPE,
            "application/query+json".parse().unwrap(),
        );
        req.headers
            .insert("x-ms-documentdb-isquery", "true".parse().unwrap());
        req.headers
            .insert("x-ms-max-item-count", "1".parse().unwrap());
        let query = |n| {
            Body::from(
                json!({"query":"SELECT TOP 2 VALUE c.id FROM c WHERE c.tenant = @p",
            "parameters":[{"name":"@p","value":n}]})
                .to_string(),
            )
        };
        let mut wrong = signed("POST", path, "docs", "dbs/Store/colls/Other");
        wrong
            .headers
            .insert("x-ms-documentdb-isquery", "true".parse().unwrap());
        assert_eq!(
            dispatch(&db, HOST, &wrong, &mut query(1))
                .await
                .unwrap_err(),
            401
        );
        let first = dispatch(&db, HOST, &req, &mut query(1)).await.unwrap();
        req.headers.insert(marker, first.headers()[marker].clone());
        assert_eq!(
            dispatch(&db, HOST, &req, &mut query(2)).await.unwrap_err(),
            BAD
        );
        let last = dispatch(&db, HOST, &req, &mut query(1)).await.unwrap();
        assert!(!last.headers().contains_key(marker));
        assert_eq!(last.headers()["x-ms-item-count"], "1");
        req.headers.insert(pk, "[2]".parse().unwrap());
        assert_eq!(
            dispatch(&db, HOST, &req, &mut query(1)).await.unwrap_err(),
            BAD
        );
        req.headers.remove(marker);
        req.headers.remove(pk);
        assert_eq!(
            dispatch(
                &db,
                HOST,
                &req,
                &mut Body::from(r#"{"query":"SELECT * FROM c"}"#)
            )
            .await
            .unwrap_err(),
            BAD
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM cosmos_documents")
                .fetch_one(&db)
                .await
                .unwrap(),
            3
        );
    }

    #[tokio::test]
    async fn partition_limits_count_utf8_bytes_not_json_escapes() {
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        init(&db).await.unwrap();
        let create = signed("POST", "/dbs", "dbs", "");
        dispatch(&db, HOST, &create, &mut Body::from(r#"{"id":"Store"}"#))
            .await
            .unwrap();
        for (version, limit) in [(1, 101), (2, 2048)] {
            let name = format!("Orders{version}");
            let spec = json!({"id":name,"partitionKey":{"paths":["/key"],"version":version}});
            let add = signed("POST", "/dbs/Store/colls", "colls", "dbs/Store");
            dispatch(&db, HOST, &add, &mut Body::from(spec.to_string()))
                .await
                .unwrap();
            let parent = format!("dbs/Store/colls/{name}");
            let mut post = signed("POST", &format!("/{parent}/docs"), "docs", &parent);
            for n in [limit, limit + 1] {
                let prefix = "a".repeat(n - 2);
                let header = format!(r#"["{prefix}\u00e9"]"#);
                post.headers
                    .insert("x-ms-documentdb-partitionkey", header.parse().unwrap());
                let doc = json!({"id":"x","key":format!("{prefix}é")});
                let result = dispatch(&db, HOST, &post, &mut Body::from(doc.to_string())).await;
                if n == limit {
                    assert_eq!(result.unwrap().status(), 201);
                } else {
                    assert_eq!(result.unwrap_err(), BAD);
                }
            }
        }

        // Oversized keys persisted before limits were enforced remain removable.
        let key = "x".repeat(102);
        let doc = json!({"id":"legacy","key":key,"_etag":"\"old\""});
        sqlx::query("INSERT INTO cosmos_documents VALUES('Store','Orders1',?,'legacy',?)")
            .bind(json!(key).to_string())
            .bind(doc.to_string())
            .execute(&db)
            .await
            .unwrap();
        let link = "dbs/Store/colls/Orders1/docs/legacy";
        for (method, expected) in [("GET", 200), ("DELETE", 204)] {
            let mut request = signed(method, &format!("/{link}"), "docs", link);
            request.headers.insert(
                "x-ms-documentdb-partitionkey",
                json!([key]).to_string().parse().unwrap(),
            );
            assert_eq!(
                dispatch(&db, HOST, &request, &mut Body::empty())
                    .await
                    .unwrap()
                    .status(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn document_writes_bind_the_path_and_typed_partition() {
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        init(&db).await.unwrap();
        for (path, kind, link, spec) in [
            ("/dbs", "dbs", "", json!({"id":"Store"})),
            (
                "/dbs/Store/colls",
                "colls",
                "dbs/Store",
                json!({"id":"Orders","partitionKey":{"paths":["/org/key"]}}),
            ),
        ] {
            dispatch(
                &db,
                HOST,
                &signed("POST", path, kind, link),
                &mut Body::from(spec.to_string()),
            )
            .await
            .unwrap();
        }
        let add = signed("POST", "/dbs/Store/colls", "colls", "dbs/Store");
        for path in ["/_etag", "/_ts", "/_rid", "/_self", "/_attachments/child"] {
            let spec = json!({"id":"Invalid","partitionKey":{"paths":[path]}});
            assert_eq!(
                dispatch(&db, HOST, &add, &mut Body::from(spec.to_string()))
                    .await
                    .unwrap_err(),
                400
            );
        }
        let parent = "dbs/Store/colls/Orders";
        let path = "/dbs/Store/colls/Orders/docs";
        let mut create = signed("POST", path, "docs", parent);
        let header = "x-ms-documentdb-partitionkey";
        // Phase 2 allowed containers partitioned on generated metadata.
        sqlx::query(
            "UPDATE cosmos_containers SET body=json_set(body,'$.partitionKey.paths[0]','/_etag')",
        )
        .execute(&db)
        .await
        .unwrap();
        create
            .headers
            .insert(header, r#"["tenantA"]"#.parse().unwrap());
        let invalid = r#"{"id":"x","_etag":"tenantA"}"#;
        assert_eq!(
            dispatch(&db, HOST, &create, &mut Body::from(invalid))
                .await
                .unwrap_err(),
            400
        );
        sqlx::query(
            "UPDATE cosmos_containers SET body=json_set(body,'$.partitionKey.paths[0]','/org/key')",
        )
        .execute(&db)
        .await
        .unwrap();
        create.headers.remove(header);
        let doc = r#"{"id":"x","org":{"key":1}}"#;
        for key in [None, Some("[1,2]")] {
            if let Some(key) = key {
                create.headers.insert(header, key.parse().unwrap());
            }
            assert_eq!(
                dispatch(&db, HOST, &create, &mut Body::from(doc))
                    .await
                    .unwrap_err(),
                400
            );
        }
        for key in [r#"["1"]"#, "[null]"] {
            create.headers.insert(header, key.parse().unwrap());
            let mismatch = dispatch(&db, HOST, &create, &mut Body::from(doc))
                .await
                .unwrap();
            assert_eq!(mismatch.status(), 400);
            assert_eq!(mismatch.headers()["x-ms-substatus"], "1001");
            let bytes = axum::body::to_bytes(mismatch.into_body(), 1024)
                .await
                .unwrap();
            let error: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(error["code"], "BadRequest");
            assert!(error["message"].as_str().unwrap().contains("PartitionKey"));
        }
        create.headers.insert(header, "[1.0]".parse().unwrap());
        assert_eq!(
            dispatch(&db, HOST, &create, &mut Body::from(doc))
                .await
                .unwrap()
                .status(),
            201
        );
        let link = "dbs/Store/colls/Orders/docs/x";
        let path = format!("/{link}");
        for (method, signature_link, body, status) in [
            ("DELETE", parent, "", 401),
            ("PUT", link, r#"{"id":"y","org":{"key":1}}"#, 400),
        ] {
            let mut req = signed(method, &path, "docs", signature_link);
            req.headers.insert(header, "[1]".parse().unwrap());
            assert_eq!(
                dispatch(&db, HOST, &req, &mut Body::from(body))
                    .await
                    .unwrap_err(),
                status
            );
        }
        let mut replace = signed("PUT", &path, "docs", link);
        replace.headers.insert(header, "[1]".parse().unwrap());
        let wrong = r#"{"id":"x","org":{"key":2}}"#;
        let mismatch = dispatch(&db, HOST, &replace, &mut Body::from(wrong))
            .await
            .unwrap();
        assert_eq!(mismatch.status(), 400);
        assert_eq!(mismatch.headers()["x-ms-substatus"], "1001");
        let mut get = signed("GET", &path, "docs", link);
        get.headers.insert(header, "[1]".parse().unwrap());
        let read = dispatch(&db, HOST, &get, &mut Body::empty()).await.unwrap();
        assert_eq!(read.status(), 200);
        get.headers
            .insert(header::IF_NONE_MATCH, read.headers()[header::ETAG].clone());
        assert_eq!(
            dispatch(&db, HOST, &get, &mut Body::empty())
                .await
                .unwrap()
                .status(),
            304
        );
    }

    #[test]
    fn etag_lists_respect_quotes_and_comparison_strength() {
        let current = r#""v1""#;
        assert!(matches_etag("*", current, false).unwrap());
        assert!(matches_etag(r#""a,b", "v1""#, current, false).unwrap());
        assert!(!matches_etag(r#"W/"v1""#, current, false).unwrap());
        assert!(matches_etag(r#"W/"v1""#, current, true).unwrap());
        assert_eq!(matches_etag(r#""v1", *"#, current, false), Err(BAD));
    }

    #[tokio::test]
    async fn continuation_belongs_to_one_database_instance() {
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        init(&db).await.unwrap();
        let create = signed("POST", "/dbs", "dbs", "");
        for name in ["A", "B"] {
            dispatch(
                &db,
                HOST,
                &create,
                &mut Body::from(json!({"id":name}).to_string()),
            )
            .await
            .unwrap();
        }
        let add = signed("POST", "/dbs/A/colls", "colls", "dbs/A");
        for name in ["first", "second"] {
            let spec = json!({"id":name,"partitionKey":{"paths":["/tenant"]}});
            dispatch(&db, HOST, &add, &mut Body::from(spec.to_string()))
                .await
                .unwrap();
        }
        let mut feed = signed("GET", "/dbs/A/colls", "colls", "dbs/A");
        feed.headers
            .insert("x-ms-max-item-count", "1".parse().unwrap());
        let first = dispatch(&db, HOST, &feed, &mut Body::empty())
            .await
            .unwrap();
        let token = first.headers()["x-ms-continuation"].clone();
        feed.headers.insert("x-ms-continuation", token.clone());
        let last = dispatch(&db, HOST, &feed, &mut Body::empty())
            .await
            .unwrap();
        assert_eq!(last.headers()["x-ms-item-count"], "1");
        assert!(!last.headers().contains_key("x-ms-continuation"));

        let delete = signed("DELETE", "/dbs/A", "dbs", "dbs/A");
        dispatch(&db, HOST, &delete, &mut Body::empty())
            .await
            .unwrap();
        dispatch(&db, HOST, &create, &mut Body::from(r#"{"id":"A"}"#))
            .await
            .unwrap();
        for mut request in [
            signed("GET", "/dbs/B/colls", "colls", "dbs/B"),
            signed("GET", "/dbs", "dbs", ""),
            feed,
        ] {
            request.headers.insert("x-ms-continuation", token.clone());
            assert_eq!(
                dispatch(&db, HOST, &request, &mut Body::empty())
                    .await
                    .unwrap_err(),
                400
            );
        }
    }

    #[tokio::test]
    async fn signatures_and_preconditions_guard_resource_changes() {
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        init(&db).await.unwrap();
        let create = signed("POST", "/dbs", "dbs", "");
        let created = dispatch(&db, HOST, &create, &mut Body::from(r#"{"id":"Store"}"#))
            .await
            .unwrap();
        assert_eq!(created.status(), 201);
        let path = "/dbs/Store/colls";
        let spec = r#"{"id":"Events","partitionKey":{"paths":["/tenant"]}}"#;
        for (kind, link) in [
            ("dbs", "dbs/Store"),
            ("colls", "dbs/store"),
            ("colls", "dbs/Other"),
        ] {
            let wrong = signed("POST", path, kind, link);
            assert_eq!(
                dispatch(&db, HOST, &wrong, &mut Body::from(spec))
                    .await
                    .unwrap_err(),
                401
            );
        }
        let add = signed("POST", path, "colls", "dbs/Store");
        let invalid = r#"{"id":"Events","partitionKey":{"paths":["invalid"]}}"#;
        assert_eq!(
            dispatch(&db, HOST, &add, &mut Body::from(invalid))
                .await
                .unwrap_err(),
            400
        );
        assert_eq!(
            dispatch(&db, HOST, &add, &mut Body::from(spec))
                .await
                .unwrap()
                .status(),
            201
        );
        let mut delete = signed("DELETE", "/dbs/Store", "dbs", "dbs/Store");
        delete
            .headers
            .insert(header::IF_MATCH, "\"stale\"".parse().unwrap());
        assert_eq!(
            dispatch(&db, HOST, &delete, &mut Body::empty())
                .await
                .unwrap_err(),
            412
        );
        for (tag, expected) in [(r#""a,*,b""#, 412), (r#""stale", *"#, 400)] {
            delete
                .headers
                .insert(header::IF_MATCH, tag.parse().unwrap());
            let status = dispatch(&db, HOST, &delete, &mut Body::empty())
                .await
                .unwrap_err();
            assert_eq!(status, expected);
        }
        delete.headers.remove(header::IF_MATCH);
        let current = created.headers()[header::ETAG].to_str().unwrap();
        delete.headers.insert(
            header::IF_NONE_MATCH,
            format!(r#""old", {current}"#).parse().unwrap(),
        );
        assert_eq!(
            dispatch(&db, HOST, &delete, &mut Body::empty())
                .await
                .unwrap_err(),
            412
        );
        let child = signed(
            "GET",
            "/dbs/Store/colls/Events",
            "colls",
            "dbs/Store/colls/Events",
        );
        assert_eq!(
            dispatch(&db, HOST, &child, &mut Body::empty())
                .await
                .unwrap()
                .status(),
            200
        );
        let mut get = signed("GET", "/dbs/Store", "dbs", "dbs/Store");
        get.headers.insert(
            header::IF_NONE_MATCH,
            created.headers()[header::ETAG].clone(),
        );
        assert_eq!(
            dispatch(&db, HOST, &get, &mut Body::empty())
                .await
                .unwrap()
                .status(),
            304
        );
    }
}
