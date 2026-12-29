use crate::{
    auth::{self, Query},
    storage::{Error, INVALID, Result, UNSUPPORTED, finish, read_body},
};
use axum::{
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::TryStreamExt;
use percent_encoding::percent_decode_str;
use serde_json::{Map, Value, json};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

mod properties;

type Object = Map<String, Value>;
const MAX_BYTES: usize = 1024 * 1024;
const PORTAL_PAGE_BYTES: usize = 4 * 1024 * 1024;
const BAD: Error = Error(StatusCode::BAD_REQUEST, "InvalidInput");
const NO_TABLE: Error = Error(StatusCode::NOT_FOUND, "TableNotFound");
const NO_ENTITY: Error = Error(StatusCode::NOT_FOUND, "ResourceNotFound");

#[derive(Clone)]
pub struct FromPortal;

pub async fn init(db: &SqlitePool) -> sqlx::Result<()> {
    sqlx::raw_sql(
        "
        CREATE TABLE IF NOT EXISTS table_names (
            id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE COLLATE NOCASE
        );
        CREATE TABLE IF NOT EXISTS entities (
            table_id INTEGER NOT NULL REFERENCES table_names(id) ON DELETE CASCADE,
            pk TEXT NOT NULL, rk TEXT NOT NULL, document TEXT NOT NULL,
            PRIMARY KEY(table_id,pk,rk)
        ) WITHOUT ROWID;
    ",
    )
    .execute(db)
    .await?;
    Ok(())
}

fn json_response(status: StatusCode, value: Value) -> Response {
    (
        status,
        [("content-type", "application/json;odata=minimalmetadata")],
        value.to_string(),
    )
        .into_response()
}

pub async fn handle(State(db): State<SqlitePool>, request: Request) -> Response {
    let (parts, mut body) = request.into_parts();
    let mut response =
        dispatch(&db, &parts, &mut body)
            .await
            .unwrap_or_else(|Error(status, code)| {
                let mut res = json_response(
                    status,
                    json!({"odata.error":{"code":code,"message":{"lang":"en-US","value":code}}}),
                );
                res.headers_mut()
                    .insert("x-ms-error-code", code.parse().unwrap());
                res
            });
    response
        .headers_mut()
        .insert("dataserviceversion", "3.0;".parse().unwrap());
    finish(&parts, &body, response)
}

pub async fn create<'a>(db: impl sqlx::SqliteExecutor<'a>, name: &str) -> sqlx::Result<bool> {
    let result =
        sqlx::query("INSERT INTO table_names(name) VALUES(?) ON CONFLICT(name) DO NOTHING")
            .bind(name)
            .execute(db)
            .await?;
    Ok(result.rows_affected() == 1)
}

pub fn valid_table(name: &str) -> Result<()> {
    if !(3..=63).contains(&name.len())
        || !name.as_bytes()[0].is_ascii_alphabetic()
        || !name.bytes().all(|c| c.is_ascii_alphanumeric())
        || name.eq_ignore_ascii_case("tables")
    {
        return Err(Error(StatusCode::BAD_REQUEST, "InvalidResourceName"));
    }
    Ok(())
}

fn key(value: &str) -> Result<String> {
    if value.len() > 1024
        || value.contains(['/', '\\', '#', '?'])
        || value.chars().any(char::is_control)
    {
        return Err(BAD);
    }
    Ok(value.to_owned())
}

// OData strings escape a single quote by doubling it.
fn literal(s: &str) -> Result<(String, &str)> {
    let mut rest = s.strip_prefix('\'').ok_or(BAD)?;
    let mut value = String::new();
    loop {
        let (part, tail) = rest.split_once('\'').ok_or(BAD)?;
        value.push_str(part);
        let Some(next) = tail.strip_prefix('\'') else {
            return Ok((key(&value)?, tail));
        };
        value.push('\'');
        rest = next;
    }
}

fn entity_keys(args: &str) -> Result<(String, String)> {
    let (pk, tail) = literal(args.strip_prefix("PartitionKey=").ok_or(BAD)?)?;
    let (rk, tail) = literal(tail.strip_prefix(",RowKey=").ok_or(BAD)?)?;
    if !tail.is_empty() {
        return Err(BAD);
    }
    Ok((pk, rk))
}

async fn object(body: &mut Body) -> Result<Object> {
    serde_json::from_slice(&read_body(body, MAX_BYTES).await?).map_err(|_| BAD)
}

fn created(p: &Parts, value: Value) -> Response {
    if p.headers
        .get("prefer")
        .is_some_and(|v| v == "return-no-content")
    {
        StatusCode::NO_CONTENT.into_response()
    } else {
        json_response(StatusCode::CREATED, value)
    }
}

const GENERATION: &str = "x-azemu-table-generation";
const STALE_TABLE: Error = Error(StatusCode::PRECONDITION_FAILED, "TableGenerationMismatch");

fn generation(p: &Parts) -> Result<&str> {
    if p.headers.get_all(GENERATION).iter().count() != 1 {
        return Err(BAD);
    }
    p.headers[GENERATION].to_str().map_err(|_| BAD)
}

async fn dispatch(db: &SqlitePool, p: &Parts, body: &mut Body) -> Result<Response> {
    let q = auth::verify_table(p).ok_or(Error(StatusCode::FORBIDDEN, "AuthenticationFailed"))?;
    crate::testing::check_failure(p)?;
    let (_, path) = p
        .uri
        .path()
        .strip_prefix('/')
        .and_then(|s| s.split_once('/'))
        .filter(|(account, _)| *account == auth::ACCOUNT)
        .ok_or(BAD)?;
    let path = percent_decode_str(path).decode_utf8().map_err(|_| BAD)?;
    let (name, args) = match path.split_once('(') {
        Some((name, s)) => (name, s.strip_suffix(')').ok_or(BAD)?),
        None => (path.as_ref(), ""),
    };
    let list = p.method == Method::GET && args.is_empty();
    let tables = name == "Tables";
    for k in q.keys() {
        match k.as_str() {
            "timeout" | "$format" => (),
            "$top" | "$filter" if list => (),
            "nexttablename" if list && tables => (),
            "nextpartitionkey" | "nextrowkey" if list && !tables => (),
            _ => return Err(UNSUPPORTED),
        }
    }
    if [
        "if-none-match",
        "if-modified-since",
        "if-unmodified-since",
        "x-http-method",
    ]
    .iter()
    .any(|h| p.headers.contains_key(*h))
        || ((tables || list) && p.headers.contains_key("if-match"))
    {
        return Err(UNSUPPORTED);
    }
    if tables {
        return tables_request(db, p, body, args, &q).await;
    }
    valid_table(name)?;
    let id: i64 = sqlx::query_scalar("SELECT id FROM table_names WHERE name=?")
        .bind(name)
        .fetch_optional(db)
        .await?
        .ok_or(NO_TABLE)?;
    let portal = p.extensions.get::<FromPortal>().is_some();
    // The write below also selects this exact id, never a replacement with the same name.
    if portal && p.method == Method::POST && generation(p)? != id.to_string() {
        return Err(STALE_TABLE);
    }
    let mut response = if list {
        query(db, Some(id), &q, portal).await?
    } else {
        let keys = if args.is_empty() {
            None
        } else {
            Some(entity_keys(args)?)
        };
        entity(db, id, keys, p, body).await?
    };
    if portal && p.method == Method::GET {
        response.headers_mut().insert(GENERATION, id.into());
    }
    Ok(response)
}

async fn tables_request(
    db: &SqlitePool,
    p: &Parts,
    body: &mut Body,
    args: &str,
    q: &Query,
) -> Result<Response> {
    let portal = p.extensions.get::<FromPortal>().is_some();
    if args.is_empty() && p.method == Method::GET {
        return query(db, None, q, portal).await;
    }
    if args.is_empty() && p.method == Method::POST {
        let data = object(body).await?;
        let table = data.get("TableName").and_then(Value::as_str).ok_or(BAD)?;
        valid_table(table)?;
        if !create(db, table).await? {
            return Err(Error(StatusCode::CONFLICT, "TableAlreadyExists"));
        }
        return Ok(created(p, json!({"TableName":table})));
    }
    let (table, tail) = literal(args)?;
    if !tail.is_empty() {
        return Err(BAD);
    }
    valid_table(&table)?;
    if p.method == Method::DELETE {
        let generation = if portal { Some(generation(p)?) } else { None };
        let result = sqlx::query(
            "DELETE FROM table_names WHERE name=? AND (? IS NULL OR CAST(id AS TEXT)=?)",
        )
        .bind(table)
        .bind(generation)
        .bind(generation)
        .execute(db)
        .await?;
        if result.rows_affected() == 0 {
            if portal {
                return Err(STALE_TABLE);
            }
            return Err(NO_TABLE);
        }
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    if p.method == Method::GET {
        let actual: String = sqlx::query_scalar("SELECT name FROM table_names WHERE name=?")
            .bind(table)
            .fetch_optional(db)
            .await?
            .ok_or(NO_TABLE)?;
        return Ok(json_response(StatusCode::OK, json!({"TableName":actual})));
    }
    Err(UNSUPPORTED)
}

fn with_tag(mut response: Response, tag: &str) -> Result<Response> {
    response
        .headers_mut()
        .insert("etag", tag.parse().map_err(|_| BAD)?);
    Ok(response)
}

// JSON.parse turns 3.0 into 3. Preserve the EDM type before the browser edits it.
fn annotate_doubles(data: &mut Object) {
    let annotations: Vec<_> = data
        .iter()
        .filter(|(_, value)| value.is_f64())
        .map(|(key, _)| format!("{key}@odata.type"))
        .collect();
    for key in annotations {
        data.entry(key).or_insert_with(|| json!("Edm.Double"));
    }
}

fn insert_keys(data: &Object) -> Result<(String, String)> {
    let key_field = |field: &str| key(data.get(field).and_then(Value::as_str).ok_or(BAD)?);
    Ok((key_field("PartitionKey")?, key_field("RowKey")?))
}

fn finalize(mut data: Object, stamp: String) -> Result<(Value, String, String)> {
    properties::validate(&mut data)?;
    let tag = format!(r#"W/"{}""#, Uuid::new_v4().simple());
    data.insert("Timestamp".into(), json!(stamp));
    data.insert("odata.etag".into(), json!(tag));
    let value = Value::Object(data);
    let document = value.to_string();
    if document.len() > MAX_BYTES {
        return Err(Error(StatusCode::BAD_REQUEST, "EntityTooLarge"));
    }
    Ok((value, tag, document))
}

pub(crate) fn fixture(mut data: Object) -> Result<(String, String, String)> {
    if serde_json::to_vec(&data).map_err(|_| BAD)?.len() > MAX_BYTES {
        return Err(Error(StatusCode::PAYLOAD_TOO_LARGE, "RequestBodyTooLarge"));
    }
    let (pk, rk) = insert_keys(&data)?;
    properties::prepare(&mut data)?;
    let (_, _, document) = finalize(data, properties::timestamp(None)?)?;
    Ok((pk, rk, document))
}

pub(crate) async fn seed(
    tx: &mut sqlx::SqliteConnection,
    name: &str,
    rows: Vec<(String, String, String)>,
) -> Result<()> {
    let id: i64 = sqlx::query_scalar("SELECT id FROM table_names WHERE name=?")
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(NO_TABLE)?;
    for (pk, rk, document) in rows {
        let result = sqlx::query(
            "INSERT INTO entities(table_id,pk,rk,document) VALUES(?,?,?,?) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(pk)
        .bind(rk)
        .bind(document)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 0 {
            return Err(Error(StatusCode::CONFLICT, "EntityAlreadyExists"));
        }
    }
    Ok(())
}

async fn entity(
    db: &SqlitePool,
    id: i64,
    keys: Option<(String, String)>,
    p: &Parts,
    body: &mut Body,
) -> Result<Response> {
    let method = p.method.as_str();
    let insert = method == "POST";
    if insert != keys.is_none()
        || !matches!(
            method,
            "POST" | "GET" | "PUT" | "MERGE" | "PATCH" | "DELETE"
        )
    {
        return Err(UNSUPPORTED);
    }
    let condition = p
        .headers
        .get("if-match")
        .map(|v| v.to_str().map_err(|_| BAD))
        .transpose()?;
    if (insert || method == "GET") && condition.is_some() {
        return Err(UNSUPPORTED);
    }
    if p.extensions.get::<FromPortal>().is_some()
        && matches!(method, "PUT" | "DELETE")
        && (matches!(condition, None | Some("*" | ""))
            || p.headers.get_all("if-match").iter().count() != 1)
    {
        return Err(BAD);
    }
    if method == "DELETE" && condition.is_none() {
        return Err(Error(StatusCode::BAD_REQUEST, "MissingRequiredHeader"));
    }
    let mut data = if matches!(method, "GET" | "DELETE") {
        Object::new()
    } else {
        object(body).await?
    };
    let (pk, rk) = match keys {
        Some(keys) => keys,
        None => insert_keys(&data)?,
    };
    for (field, value) in [("PartitionKey", &pk), ("RowKey", &rk)] {
        if data.get(field).is_some_and(|v| v.as_str() != Some(value)) {
            return Err(BAD);
        }
        data.insert(field.to_owned(), json!(value));
    }
    let mut tx = if method == "GET" {
        db.begin().await?
    } else {
        db.begin_with("BEGIN IMMEDIATE").await?
    };
    let old: Option<String> =
        sqlx::query_scalar("SELECT document FROM entities WHERE table_id=? AND pk=? AND rk=?")
            .bind(id)
            .bind(&pk)
            .bind(&rk)
            .fetch_optional(&mut *tx)
            .await?;
    if insert && old.is_some() {
        return Err(Error(StatusCode::CONFLICT, "EntityAlreadyExists"));
    }
    let previous = old
        .map(|s| serde_json::from_str::<Object>(&s))
        .transpose()
        .map_err(|_| BAD)?;
    if let Some(tag) = condition {
        let stored = previous.as_ref().ok_or(NO_ENTITY)?;
        if tag != "*" && stored["odata.etag"] != tag {
            return Err(Error(
                StatusCode::PRECONDITION_FAILED,
                "UpdateConditionNotSatisfied",
            ));
        }
    }
    if method == "GET" {
        let mut value = previous.ok_or(NO_ENTITY)?;
        tx.commit().await?;
        if p.extensions.get::<FromPortal>().is_some() {
            annotate_doubles(&mut value);
        }
        let tag = value["odata.etag"].as_str().ok_or(BAD)?.to_owned();
        return with_tag(json_response(StatusCode::OK, Value::Object(value)), &tag);
    }
    if method == "DELETE" {
        sqlx::query("DELETE FROM entities WHERE table_id=? AND pk=? AND rk=?")
            .bind(id)
            .bind(pk)
            .bind(rk)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    properties::prepare(&mut data)?;
    let stamp = properties::timestamp(previous.as_ref())?;
    if matches!(method, "MERGE" | "PATCH")
        && let Some(mut stored) = previous
    {
        for k in data.keys() {
            stored.remove(&format!("{k}@odata.type"));
        }
        stored.extend(data);
        data = stored;
    }
    let (value, tag, document) = finalize(data, stamp)?;
    // An old request must not target a new table with the same name.
    let result = sqlx::query(
        "INSERT INTO entities(table_id,pk,rk,document)
        SELECT id,?,?,? FROM table_names WHERE id=?
        ON CONFLICT(table_id,pk,rk) DO UPDATE SET document=excluded.document",
    )
    .bind(pk)
    .bind(rk)
    .bind(document)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() == 0 {
        return Err(NO_TABLE);
    }
    tx.commit().await?;
    with_tag(
        if insert {
            created(p, value)
        } else {
            StatusCode::NO_CONTENT.into_response()
        },
        &tag,
    )
}

fn continuation(q: &Query, field: &str) -> Result<String> {
    let Some(token) = q.get(field) else {
        return Ok(String::new());
    };
    let bytes = URL_SAFE_NO_PAD
        .decode(token.strip_prefix('v').ok_or(INVALID)?)
        .map_err(|_| INVALID)?;
    key(std::str::from_utf8(&bytes).map_err(|_| INVALID)?)
}

async fn query(db: &SqlitePool, table: Option<i64>, q: &Query, portal: bool) -> Result<Response> {
    let limit = q
        .get("$top")
        .map(|v| v.parse::<usize>())
        .transpose()
        .map_err(|_| INVALID)?
        .unwrap_or(1000);
    if limit == 0 {
        return Err(INVALID);
    }
    let filter = q
        .get("$filter")
        .map(|s| {
            let field = if table.is_some() {
                "PartitionKey eq "
            } else {
                "TableName eq "
            };
            let (value, tail) = literal(s.trim().strip_prefix(field).ok_or(UNSUPPORTED)?)?;
            if !tail.is_empty() {
                return Err(UNSUPPORTED);
            }
            Ok(value)
        })
        .transpose()?;
    // Bound the number of full JSON documents buffered per page.
    let limit = limit.min(if table.is_some() { 32 } else { 1000 });
    let mut rows = if let Some(id) = table {
        if q.contains_key("nextpartitionkey") != q.contains_key("nextrowkey") {
            return Err(INVALID);
        }
        let pk = continuation(q, "nextpartitionkey")?;
        let rk = continuation(q, "nextrowkey")?;
        // Keep equality on the partition key visible to the composite primary key.
        let page = if let Some(partition) = filter {
            if q.contains_key("nextpartitionkey") && pk != partition {
                return Err(INVALID);
            }
            sqlx::query(
                "SELECT pk,rk,document FROM entities WHERE table_id=?
                         AND pk=? AND rk>=? ORDER BY rk LIMIT ?",
            )
            .bind(id)
            .bind(partition)
            .bind(rk)
        } else {
            sqlx::query(
                "SELECT pk,rk,document FROM entities WHERE table_id=?
                         AND (pk,rk)>=(?,?) ORDER BY pk,rk LIMIT ?",
            )
            .bind(id)
            .bind(pk)
            .bind(rk)
        };
        page.bind((limit + 1) as i64).fetch(db)
    } else {
        let name = continuation(q, "nexttablename")?;
        sqlx::query("SELECT id,name FROM table_names WHERE name>=? AND (? IS NULL OR name=?) ORDER BY name LIMIT ?")
            .bind(name).bind(filter.as_deref()).bind(filter.as_deref()).bind((limit+1) as i64)
            .fetch(db)
    };
    let mut body = String::from(r#"{"value":["#);
    let mut next_row = None;
    let mut count = 0;
    while let Some(row) = rows.try_next().await? {
        if count == limit {
            next_row = Some(row);
            break;
        }
        let start = body.len();
        if count != 0 {
            body.push(',');
        }
        if table.is_some() {
            let document: &str = row.get("document");
            if portal {
                let mut data = serde_json::from_str(document).map_err(|_| BAD)?;
                annotate_doubles(&mut data);
                body.push_str(&Value::Object(data).to_string());
                // Include the closing ]} and resume at the first row that did not fit.
                if body.len() + 2 > PORTAL_PAGE_BYTES && count != 0 {
                    body.truncate(start);
                    next_row = Some(row);
                    break;
                }
            } else {
                body.push_str(document);
            }
        } else {
            let mut entry = json!({"TableName":row.get::<&str,_>("name")});
            if portal {
                entry["AzemuGeneration"] = json!(row.get::<i64, _>("id").to_string());
            }
            body.push_str(&entry.to_string());
        }
        count += 1;
    }
    body.push_str("]}");
    let mut response = (
        [("content-type", "application/json;odata=minimalmetadata")],
        body,
    )
        .into_response();
    if let Some(row) = next_row {
        let mut next = |field: &'static str, value: &str| {
            let token = format!("v{}", URL_SAFE_NO_PAD.encode(value));
            response.headers_mut().insert(field, token.parse().unwrap());
        };
        if table.is_some() {
            next("x-ms-continuation-nextpartitionkey", row.get("pk"));
            next("x-ms-continuation-nextrowkey", row.get("rk"));
        } else {
            next("x-ms-continuation-nexttablename", row.get("name"));
        }
    }
    Ok(response)
}
