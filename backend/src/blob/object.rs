use super::*;
use tokio::sync::Semaphore;

// Bound in-flight request bodies, not SQLite or socket memory.
static UPLOADS: Semaphore = Semaphore::const_new(4);

pub(super) async fn put(
    db: &SqlitePool,
    container: &str,
    generation: &str,
    name: &str,
    headers: &HeaderMap,
    body: &mut Body,
) -> Result<Response> {
    if !headers.contains_key("content-length") {
        return Err(Error(
            StatusCode::LENGTH_REQUIRED,
            "MissingContentLengthHeader",
        ));
    }
    if headers
        .get("x-ms-blob-type")
        .is_none_or(|v| v != "BlockBlob")
    {
        return Err(UNSUPPORTED);
    }
    let _permit = UPLOADS
        .try_acquire()
        .map_err(|_| Error(StatusCode::SERVICE_UNAVAILABLE, "ServerBusy"))?;
    let data = read_body(body, MAX_BYTES).await?;
    let digest = integrity::check(headers, &data)?;
    let (modified, tag) = new_version();
    let upload = store::Upload {
        modified: &modified,
        tag: &tag,
        properties: &store::ContentProperties::from_headers(headers, &digest)?,
        data: &data,
        overwrite: !headers.contains_key("if-none-match"),
    };
    match store::put(db, container, generation, name, upload).await? {
        store::Put::Stored => (),
        store::Put::MissingContainer => return Err(NO_CONTAINER),
        store::Put::AlreadyExists => return Err(Error(StatusCode::CONFLICT, "BlobAlreadyExists")),
    }
    properties(
        (StatusCode::CREATED, [("content-md5", digest)]).into_response(),
        &modified,
        &tag,
    )
}

const BAD_RANGE: Error = Error(StatusCode::RANGE_NOT_SATISFIABLE, "InvalidRange");

fn parse_range(value: &str) -> Result<store::Read> {
    let (start, end) = value
        .strip_prefix("bytes=")
        .and_then(|s| s.split_once('-'))
        .ok_or(INVALID)?;
    let start = start.parse::<u64>().map_err(|_| INVALID)?;
    let end = if end.is_empty() {
        u64::MAX
    } else {
        end.parse().map_err(|_| INVALID)?
    };
    if start > end || start >= MAX_BYTES as u64 {
        return Err(BAD_RANGE);
    }
    let last = end.min(MAX_BYTES as u64 - 1);
    Ok(store::Read::Range {
        start: start as i64,
        count: (last - start + 1) as i64,
    })
}

fn check_if_match(headers: &HeaderMap, etag: &str) -> Result<()> {
    let Some(value) = headers.get("if-match") else {
        return Ok(());
    };
    let value = value
        .to_str()
        .map_err(|_| Error(StatusCode::BAD_REQUEST, "InvalidHeaderValue"))?;
    // A comma inside an opaque quoted tag is not a list separator.
    let mut quoted = false;
    let tags = value.split(|ch| {
        if ch == '"' {
            quoted = !quoted;
        }
        ch == ',' && !quoted
    });
    let bare = etag.trim_matches('"');
    if value == "*" || tags.map(str::trim).any(|tag| tag == etag || tag == bare) {
        return Ok(());
    }
    Err(Error(StatusCode::PRECONDITION_FAILED, "ConditionNotMet"))
}

pub(super) async fn delete_version(
    db: &SqlitePool,
    container: &str,
    name: &str,
    headers: &HeaderMap,
) -> Result<Response> {
    let blob = store::get(db, container, name, store::Read::Properties)
        .await?
        .ok_or(NO_BLOB)?;
    check_if_match(headers, &blob.tag)?;
    // A replacement between the read and the DELETE must survive.
    if !store::remove_version(db, container, name, &blob.tag).await? {
        return Err(Error(StatusCode::PRECONDITION_FAILED, "ConditionNotMet"));
    }
    Ok(StatusCode::ACCEPTED.into_response())
}

pub(super) async fn get(
    db: &SqlitePool,
    container: &str,
    name: &str,
    p: &Parts,
) -> Result<Response> {
    let read = if p.method == Method::HEAD {
        store::Read::Properties
    } else if let Some(header) = p
        .headers
        .get("x-ms-range")
        .or_else(|| p.headers.get("range"))
    {
        parse_range(header.to_str().map_err(|_| INVALID)?)?
    } else {
        store::Read::Full
    };
    let partial = matches!(read, store::Read::Range { .. });
    let range_md5 = integrity::range_md5(&p.headers, partial)?;
    let blob = store::get(db, container, name, read)
        .await?
        .ok_or(NO_BLOB)?;
    check_if_match(&p.headers, &blob.tag)?;
    let mut response = match read {
        store::Read::Properties => {
            ([("content-length", blob.size.to_string())], ()).into_response()
        }
        store::Read::Full => blob.data.into_response(),
        store::Read::Range { start, .. } => {
            if start >= blob.size {
                return Err(BAD_RANGE);
            }
            let last = start + blob.data.len() as i64 - 1;
            let range = format!("bytes {start}-{last}/{}", blob.size);
            let digest = range_md5
                .then(|| integrity::digest_range(&blob.data))
                .transpose()?;
            let mut response = (
                StatusCode::PARTIAL_CONTENT,
                [("content-range", range)],
                blob.data,
            )
                .into_response();
            if let Some(digest) = digest {
                response
                    .headers_mut()
                    .insert("content-md5", digest.parse().unwrap());
            }
            response
        }
    };
    let h = response.headers_mut();
    for (key, value) in blob.properties.fields() {
        let key = if partial && key == "Content-MD5" {
            "x-ms-blob-content-md5"
        } else {
            key
        };
        let name = axum::http::HeaderName::from_bytes(key.as_bytes()).map_err(|_| INVALID)?;
        h.insert(name, value.parse().map_err(|_| INVALID)?);
    }
    h.insert("x-ms-blob-type", "BlockBlob".parse().unwrap());
    h.insert("accept-ranges", "bytes".parse().unwrap());
    properties(response, &blob.modified, &blob.tag)
}
