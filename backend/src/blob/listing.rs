use super::*;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use std::fmt::Write;

fn needs_encoding(value: &str) -> bool {
    value.contains(['\u{fffe}', '\u{ffff}'])
}

fn write_name(body: &mut String, tag: &str, value: &str) {
    if needs_encoding(value) {
        let encoded = utf8_percent_encode(value, NON_ALPHANUMERIC);
        write!(body, "<{tag} Encoded=\"true\">{encoded}</{tag}>").unwrap();
    } else {
        write!(body, "<{tag}>{}</{tag}>", Xml(value)).unwrap();
    }
}

pub(super) async fn list(
    db: &SqlitePool,
    p: &Parts,
    q: &Query,
    container: Option<&str>,
) -> Result<Response> {
    if q.get("include").is_some_and(|s| !s.is_empty())
        || q.keys().any(|k| {
            !matches!(
                k.as_str(),
                "include" | "comp" | "timeout" | "restype" | "prefix" | "marker" | "maxresults"
            )
        })
    {
        return Err(UNSUPPORTED);
    }
    let param = |key: &str| q.get(key).map(String::as_str).unwrap_or("");
    if param("prefix").chars().any(char::is_control) {
        return Err(INVALID);
    }
    let limit = q
        .get("maxresults")
        .map(|n| n.parse::<i64>())
        .transpose()
        .map_err(|_| INVALID)?
        .unwrap_or(5000)
        .min(5000);
    if limit < 1 {
        return Err(INVALID);
    }
    // DEL is legal XML but excluded from blob names, including legacy markers.
    const ENCODED_MARKER: char = '\x7f';
    let after = match param("marker").strip_prefix(ENCODED_MARKER) {
        Some(token) => percent_decode_str(token)
            .decode_utf8()
            .map_err(|_| INVALID)?,
        None => param("marker").into(),
    };
    let mut entries = store::list(db, container, param("prefix"), &after, limit + 1).await?;
    let more = entries.len() > limit as usize;
    entries.truncate(limit as usize);
    let marker = if more {
        entries.last().map_or("", |entry| entry.name.as_str())
    } else {
        ""
    };
    let host = p
        .headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .ok_or(INVALID)?;
    let kind = if container.is_some() {
        "Blob"
    } else {
        "Container"
    };
    let attr = container
        .map(|c| format!(" ContainerName=\"{c}\""))
        .unwrap_or_default();
    let mut body = format!(
        "<EnumerationResults ServiceEndpoint=\"http://{}/{}\"{attr}>",
        Xml(host),
        auth::ACCOUNT,
    );
    write_name(&mut body, "Prefix", param("prefix"));
    write!(body, "<MaxResults>{limit}</MaxResults><{kind}s>").unwrap();
    for entry in &entries {
        write!(body, "<{kind}>").unwrap();
        write_name(&mut body, "Name", &entry.name);
        body.push_str("<Properties>");
        write!(
            body,
            "<Last-Modified>{}</Last-Modified><Etag>{}</Etag>",
            Xml(&entry.modified),
            Xml(&entry.tag)
        )
        .unwrap();
        if let Some(properties) = &entry.properties {
            write!(body, "<Content-Length>{}</Content-Length>", entry.size).unwrap();
            for (key, value) in properties.fields() {
                write!(body, "<{key}>{}</{key}>", Xml(value)).unwrap();
            }
            body.push_str("<BlobType>BlockBlob</BlobType>");
        }
        write!(body, "</Properties></{kind}>").unwrap();
    }
    write!(body, "</{kind}s><NextMarker>").unwrap();
    if needs_encoding(marker) {
        write!(
            body,
            "{ENCODED_MARKER}{}",
            utf8_percent_encode(marker, NON_ALPHANUMERIC)
        )
        .unwrap();
    } else {
        write!(body, "{}", Xml(marker)).unwrap();
    }
    body.push_str("</NextMarker></EnumerationResults>");
    Ok(([("content-type", "application/xml")], body).into_response())
}
