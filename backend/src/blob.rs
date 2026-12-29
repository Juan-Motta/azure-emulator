mod integrity;
mod listing;
mod object;

use crate::{
    auth::{self, Query},
    storage::{Error, INVALID, Result, UNSUPPORTED, Xml, finish, read_body, valid_name},
    store,
};
use axum::{
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use percent_encoding::percent_decode_str;
use sqlx::SqlitePool;
use std::time::SystemTime;
use uuid::Uuid;

pub(crate) const MAX_BYTES: usize = 8 * 1024 * 1024;
const NO_CONTAINER: Error = Error(StatusCode::NOT_FOUND, "ContainerNotFound");
const NO_BLOB: Error = Error(StatusCode::NOT_FOUND, "BlobNotFound");

pub(crate) fn valid_blob_name(name: &str) -> bool {
    !name.is_empty() && name.chars().nth(1024).is_none()
}

pub async fn handle(State(db): State<SqlitePool>, request: Request) -> Response {
    let (parts, mut body) = request.into_parts();
    let response = dispatch(&db, &parts, &mut body).await.into_response();
    finish(&parts, &body, response)
}

pub fn new_version() -> (String, String) {
    (
        httpdate::fmt_http_date(SystemTime::now()),
        format!("\"{}\"", Uuid::new_v4().simple()),
    )
}

fn properties(mut response: Response, modified: &str, tag: &str) -> Result<Response> {
    response
        .headers_mut()
        .insert("last-modified", modified.parse().map_err(|_| INVALID)?);
    response
        .headers_mut()
        .insert("etag", tag.parse().map_err(|_| INVALID)?);
    Ok(response)
}

fn validate_conditions(headers: &HeaderMap, method: &Method) -> Result<()> {
    if [
        "if-modified-since",
        "if-unmodified-since",
        "x-ms-lease-id",
        "x-ms-delete-snapshots",
        "x-ms-delete-type-permanent",
        "x-ms-if-tags",
        "x-ms-tags",
        "x-ms-immutability-policy-until-date",
        "x-ms-legal-hold",
        "x-ms-copy-source",
    ]
    .iter()
    .any(|h| headers.contains_key(*h))
        || headers
            .get("if-none-match")
            .is_some_and(|v| method != Method::PUT || v != "*")
        || headers.keys().any(|k| k.as_str().starts_with("x-ms-meta-"))
    {
        return Err(UNSUPPORTED);
    }
    Ok(())
}

enum Resource<'a> {
    Account,
    Container(&'a str),
    Blob(&'a str, &'a str),
}

fn resource<'a>(path: &'a str, query: &Query, p: &Parts) -> Result<Resource<'a>> {
    let invalid_name = Error(StatusCode::BAD_REQUEST, "InvalidResourceName");
    let mut parts = path.splitn(3, '/');
    if parts.next() != Some(auth::ACCOUNT) || path.chars().any(char::is_control) {
        return Err(invalid_name);
    }
    validate_conditions(&p.headers, &p.method)?;
    let container = parts.next().unwrap_or_default();
    let name = parts.next();
    let kind = query.get("restype").map(String::as_str);
    if container.is_empty() {
        return match (name, kind) {
            (None, None) => Ok(Resource::Account),
            _ => Err(INVALID),
        };
    }
    if !valid_name(container) {
        return Err(invalid_name);
    }
    match (name, kind) {
        (None, Some("container")) => Ok(Resource::Container(container)),
        (Some(n), None) => Ok(Resource::Blob(container, n)),
        _ => Err(UNSUPPORTED),
    }
}

async fn dispatch(db: &SqlitePool, p: &Parts, body: &mut Body) -> Result<Response> {
    let q = auth::verify(p).ok_or(Error(StatusCode::FORBIDDEN, "AuthenticationFailed"))?;
    crate::testing::check_failure(p)?;
    let path = percent_decode_str(p.uri.path())
        .decode_utf8()
        .map_err(|_| INVALID)?;
    let resource = resource(path.strip_prefix('/').ok_or(INVALID)?, &q, p)?;
    if p.headers.contains_key("if-match")
        && !(matches!(resource, Resource::Blob(..))
            && matches!(p.method, Method::GET | Method::HEAD | Method::DELETE))
    {
        return Err(UNSUPPORTED);
    }
    if let Some(comp) = q.get("comp") {
        if comp != "list" || p.method != Method::GET {
            return Err(UNSUPPORTED);
        }
        let container = match resource {
            Resource::Account => None,
            Resource::Container(c) => {
                store::container_info(db, c).await?.ok_or(NO_CONTAINER)?;
                Some(c)
            }
            Resource::Blob(..) => return Err(UNSUPPORTED),
        };
        return listing::list(db, p, &q, container).await;
    }
    if q.keys()
        .any(|k| !matches!(k.as_str(), "restype" | "timeout"))
    {
        return Err(UNSUPPORTED);
    }
    match resource {
        Resource::Account => Err(UNSUPPORTED),
        Resource::Container(c) if p.method == Method::PUT => {
            let (date, tag) = new_version();
            if !store::create(db, c, &date, &tag).await? {
                return Err(Error(StatusCode::CONFLICT, "ContainerAlreadyExists"));
            }
            properties(StatusCode::CREATED.into_response(), &date, &tag)
        }
        Resource::Container(c) => {
            let (date, tag) = store::container_info(db, c).await?.ok_or(NO_CONTAINER)?;
            match p.method {
                Method::HEAD | Method::GET => {
                    properties(StatusCode::OK.into_response(), &date, &tag)
                }
                Method::DELETE => remove(db, c, None).await,
                _ => Err(UNSUPPORTED),
            }
        }
        Resource::Blob(c, name) => {
            let (_, generation) = store::container_info(db, c).await?.ok_or(NO_CONTAINER)?;
            match p.method {
                Method::DELETE if p.headers.contains_key("if-match") => {
                    object::delete_version(db, c, name, &p.headers).await
                }
                Method::DELETE => remove(db, c, Some(name)).await,
                _ if !valid_blob_name(name) => Err(INVALID),
                Method::PUT => object::put(db, c, &generation, name, &p.headers, body).await,
                Method::GET | Method::HEAD => object::get(db, c, name, p).await,
                _ => Err(UNSUPPORTED),
            }
        }
    }
}

async fn remove(db: &SqlitePool, container: &str, name: Option<&str>) -> Result<Response> {
    if !store::remove(db, container, name).await? {
        return Err(if name.is_some() {
            NO_BLOB
        } else {
            NO_CONTAINER
        });
    }
    Ok(StatusCode::ACCEPTED.into_response())
}

impl store::ContentProperties {
    fn from_headers(headers: &HeaderMap, digest: &str) -> Result<Self> {
        let value = |name: &str| {
            headers
                .get(format!("x-ms-blob-{name}"))
                .or_else(|| headers.get(name))
                .map(|v| v.to_str().map(str::to_owned).map_err(|_| INVALID))
                .transpose()
        };
        Ok(Self {
            mime: value("content-type")?.unwrap_or_else(|| "application/octet-stream".into()),
            encoding: value("content-encoding")?,
            language: value("content-language")?,
            disposition: value("content-disposition")?,
            cache_control: value("cache-control")?,
            md5: Some(digest.to_owned()),
        })
    }

    fn fields(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("Content-Type", Some(self.mime.as_str())),
            ("Content-Encoding", self.encoding.as_deref()),
            ("Content-Language", self.language.as_deref()),
            ("Content-Disposition", self.disposition.as_deref()),
            ("Cache-Control", self.cache_control.as_deref()),
            ("Content-MD5", self.md5.as_deref()),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.map(|s| (k, s)))
    }
}
