use super::*;

const DOCUMENT_LIMIT: usize = 2 * 1024 * 1024;

fn valid_document_id(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
        && id.len() <= 1023
        && !id.contains(['/', '\\', '?', '#'])
        && !id.chars().any(char::is_control)
}

// Preserve JSON types and distinguish a missing property from an explicit null.
pub(super) fn partition(value: Option<&Value>) -> Result<String> {
    match value {
        None => Ok("{}".into()),
        Some(Value::Number(n)) => {
            let n = n.as_f64().ok_or(BAD)?;
            if n.abs() > 9_007_199_254_740_991.0 {
                return Err(BAD);
            }
            Ok(if n == 0.0 { "0".into() } else { n.to_string() })
        }
        Some(v @ (Value::String(_) | Value::Bool(_) | Value::Null)) => Ok(v.to_string()),
        _ => Err(BAD),
    }
}

pub(super) fn partition_header(p: &Parts) -> Result<(String, usize)> {
    let raw = crate::config_tls::unique(&p.headers, "x-ms-documentdb-partitionkey").ok_or(BAD)?;
    let [key]: [Value; 1] = serde_json::from_str(raw).map_err(|_| BAD)?;
    let size = key.as_str().map_or(0, str::len);
    let pk = partition(Some(&key).filter(|v| !v.as_object().is_some_and(|o| o.is_empty())))?;
    Ok((pk, size))
}

pub(super) fn partition_limit(parent: &Value) -> usize {
    if parent["partitionKey"]["version"] == 1 {
        101
    } else {
        2048
    }
}

pub(super) async fn container_info(
    conn: &mut SqliteConnection,
    database: &str,
    container: &str,
) -> Result<Value> {
    let raw: String = sqlx::query_scalar("SELECT body FROM cosmos_containers WHERE db=? AND id=?")
        .bind(database)
        .bind(container)
        .fetch_optional(conn)
        .await
        .map_err(|_| INTERNAL)?
        .ok_or(MISSING)?;
    serde_json::from_str(&raw).map_err(|_| INTERNAL)
}

pub(super) async fn dispatch(
    db: &SqlitePool,
    host: &str,
    p: &Parts,
    body: &mut Body,
    database: &str,
    container: &str,
    rest: &[&str],
) -> Result<Response> {
    let database = decode(database)?;
    let container = decode(container)?;
    let mut link = format!("dbs/{database}/colls/{container}");
    let target = match rest {
        [] => None,
        [id] => {
            let id = percent_decode_str(id).decode_utf8().map_err(|_| BAD)?;
            if !valid_document_id(&id) {
                return Err(BAD);
            }
            link.push_str("/docs/");
            link.push_str(&id);
            Some(id)
        }
        _ => return Err(StatusCode::NOT_IMPLEMENTED),
    };
    gateway::authorize(host, p, "docs", &link)?;
    let write = match (&p.method, target.is_some()) {
        (&Method::POST, false) | (&Method::PUT, true) => true,
        (&Method::GET | &Method::DELETE, true) => false,
        _ => return Err(StatusCode::METHOD_NOT_ALLOWED),
    };
    if query::requested(p) {
        if target.is_some() {
            return Err(BAD);
        }
        return query::execute(db, p, body, &database, &container).await;
    }
    let upsert = p.method == Method::POST
        && p.headers
            .get("x-ms-documentdb-is-upsert")
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"true"));
    let (value, mut tx) = begin(db, p, body, target.is_some() || upsert, DOCUMENT_LIMIT).await?;
    let (pk, size) = partition_header(p)?;
    let parent = container_info(&mut tx, &database, &container).await?;
    if p.method == Method::POST {
        check_parent(p, parent["_rid"].as_str().ok_or(INTERNAL)?)?;
    }
    let oversized = size > partition_limit(&parent);
    // Keep existing oversized documents readable and removable, but never write one.
    if oversized && write {
        return Err(BAD);
    }
    let id = if write {
        let id = document_id(&value)?;
        let field = partition_field(&parent, &value)?;
        if target.as_deref().is_some_and(|t| t != id) {
            return Err(BAD);
        }
        if partition(field)? != pk {
            let mut response = gateway::json_response(BAD, json!({
                "code":"BadRequest",
                "message":"PartitionKey extracted from document doesn't match the one specified in the header."
            }));
            response.headers_mut().insert("x-ms-substatus", "1001".parse().unwrap());
            return Ok(response);
        }
        id
    } else {
        target.as_deref().ok_or(BAD)?
    }
    .to_owned();

    let delete = p.method == Method::DELETE;
    let conditional =
        p.headers.contains_key(header::IF_MATCH) || p.headers.contains_key(header::IF_NONE_MATCH);
    let create = !upsert && target.is_none();
    let existence_only = create || (delete && !conditional);
    let select = if p.method == Method::GET {
        "SELECT body FROM cosmos_documents WHERE db=? AND container=? AND pk=? AND id=?"
    } else if existence_only {
        "SELECT id FROM cosmos_documents WHERE db=? AND container=? AND pk=? AND id=?"
    } else {
        "SELECT json_object('_etag',json_extract(body,'$._etag'),'_rid',json_extract(body,'$._rid'))
         FROM cosmos_documents WHERE db=? AND container=? AND pk=? AND id=?"
    };
    let old: Option<String> = sqlx::query_scalar(select)
        .bind(&database)
        .bind(&container)
        .bind(&pk)
        .bind(&id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| INTERNAL)?;
    if old.is_none() && target.is_some() {
        return Err(if oversized { BAD } else { MISSING });
    }
    if old.is_some() && create {
        return Err(StatusCode::CONFLICT);
    }
    let old = old
        .filter(|_| !existence_only)
        .as_deref()
        .map(serde_json::from_str::<Value>)
        .transpose()
        .map_err(|_| INTERNAL)?;
    if let Some(current) = &old
        && let Some(response) = preconditions(p, current["_etag"].as_str().ok_or(INTERNAL)?)?
    {
        return Ok(response);
    }
    let response = if p.method == Method::GET {
        item(StatusCode::OK, old.ok_or(MISSING)?)?
    } else if delete {
        sqlx::query("DELETE FROM cosmos_documents WHERE db=? AND container=? AND pk=? AND id=?")
            .bind(&database)
            .bind(&container)
            .bind(&pk)
            .bind(&id)
            .execute(&mut *tx)
            .await
            .map_err(|_| INTERNAL)?;
        StatusCode::NO_CONTENT.into_response()
    } else {
        let (status, value) =
            save(&mut tx, &database, &parent, &pk, &id, value, old.as_ref()).await?;
        item(status, value)?
    };
    tx.commit().await.map_err(|_| INTERNAL)?;
    Ok(response)
}

fn document_id(value: &Value) -> Result<&str> {
    value["id"]
        .as_str()
        .filter(|id| valid_document_id(id))
        .ok_or(BAD)
}

fn partition_field<'a>(parent: &Value, value: &'a Value) -> Result<Option<&'a Value>> {
    Ok(partition_path(&parent["partitionKey"])?
        .split('/')
        .try_fold(value, |obj, part| obj.get(part)))
}

pub(crate) async fn seed_document(
    tx: &mut sqlx::SqliteConnection,
    database: &str,
    parent: &Value,
    value: Value,
) -> Result<()> {
    if value.to_string().len() > DOCUMENT_LIMIT {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let id = document_id(&value)?.to_owned();
    let field = partition_field(parent, &value)?;
    if field
        .and_then(Value::as_str)
        .is_some_and(|s| s.len() > partition_limit(parent))
    {
        return Err(BAD);
    }
    let pk = partition(field)?;
    save(tx, database, parent, &pk, &id, value, None).await?;
    Ok(())
}

async fn save(
    tx: &mut sqlx::SqliteConnection,
    database: &str,
    parent: &Value,
    pk: &str,
    id: &str,
    mut value: Value,
    old: Option<&Value>,
) -> Result<(StatusCode, Value)> {
    let container = parent["id"].as_str().ok_or(INTERNAL)?;
    let (rid, status) = if let Some(current) = old {
        (
            current["_rid"].as_str().ok_or(INTERNAL)?.to_owned(),
            StatusCode::OK,
        )
    } else {
        let parent_rid = parent["_rid"].as_str().ok_or(INTERNAL)?;
        let mut bytes = STANDARD
            .decode(parent_rid.replace('-', "/"))
            .map_err(|_| INTERNAL)?;
        bytes.extend_from_slice(&Uuid::new_v4().as_bytes()[..8]);
        bytes[15] &= 0x0f;
        (
            STANDARD.encode(bytes).replace('/', "-"),
            StatusCode::CREATED,
        )
    };
    let base = parent["_self"].as_str().ok_or(INTERNAL)?;
    value["_self"] = format!("{base}docs/{rid}/").into();
    value["_rid"] = rid.into();
    stamp(&mut value);
    value["_attachments"] = "attachments/".into();
    // Only replace a document already read in this transaction. A fixture
    // never supplies an old version, so a duplicate must not overwrite it.
    let written = sqlx::query(
        "INSERT INTO cosmos_documents(db,container,pk,id,body) VALUES(?,?,?,?,?)
                     ON CONFLICT(db,container,pk,id) DO UPDATE SET body=excluded.body WHERE ?",
    )
    .bind(database)
    .bind(container)
    .bind(pk)
    .bind(id)
    .bind(value.to_string())
    .bind(old.is_some())
    .execute(tx)
    .await
    .map_err(|_| INTERNAL)?;
    if written.rows_affected() == 0 {
        return Err(StatusCode::CONFLICT);
    }
    Ok((status, value))
}

// The .NET Gateway resolves a container RID before point operations.
pub(super) async fn ranges(
    db: &SqlitePool,
    host: &str,
    p: &Parts,
    database: &str,
    container: &str,
) -> Result<Response> {
    let database = decode(database)?;
    let container = decode(container)?;
    gateway::authorize(host, p, "pkranges", &container.to_ascii_lowercase())?;
    if p.method != Method::GET {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    let link = format!("dbs/{database}/colls/{container}/");
    let etag: String = sqlx::query_scalar(
        "SELECT json_extract(body,'$._etag') FROM cosmos_containers
         WHERE json_extract(body,'$._rid')=? AND json_extract(body,'$._self')=?",
    )
    .bind(&container)
    .bind(link)
    .fetch_optional(db)
    .await
    .map_err(|_| INTERNAL)?
    .ok_or(MISSING)?;
    if let Some(response) = preconditions(p, &etag)? {
        return Ok(response);
    }
    let mut response = gateway::json_response(
        StatusCode::OK,
        json!({
            "_rid":container, "_count":1,
            "PartitionKeyRanges":[{"id":"0","minInclusive":"","maxExclusive":"FF"}]
        }),
    );
    response
        .headers_mut()
        .insert(header::ETAG, etag.parse().map_err(|_| INTERNAL)?);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partition_identity_disallows_lossy_integers() {
        assert_ne!(partition(None), partition(Some(&Value::Null)));
        assert_eq!(partition(Some(&json!(9007199254740993_u64))), Err(BAD));
    }
}
