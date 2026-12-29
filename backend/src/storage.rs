use axum::{
    body::{Body, Bytes, HttpBody, to_bytes},
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use std::{fmt, time::Duration};
use uuid::Uuid;

pub type Result<T> = std::result::Result<T, Error>;
pub struct Error(pub StatusCode, pub &'static str);
pub const INVALID: Error = Error(StatusCode::BAD_REQUEST, "InvalidQueryParameterValue");
pub const UNSUPPORTED: Error = Error(StatusCode::NOT_IMPLEMENTED, "NotImplemented");
impl From<sqlx::Error> for Error {
    fn from(err: sqlx::Error) -> Self {
        eprintln!("Storage error: {err}");
        Error(StatusCode::INTERNAL_SERVER_ERROR, "InternalError")
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let Self(status, code) = self;
        (
            status,
            [
                ("x-ms-error-code", code),
                ("content-type", "application/xml"),
            ],
            format!("<Error><Code>{code}</Code><Message>{code}</Message></Error>"),
        )
            .into_response()
    }
}

pub async fn read_body(body: &mut Body, limit: usize) -> Result<Bytes> {
    let read = to_bytes(std::mem::take(body), limit);
    tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .map_err(|_| Error(StatusCode::REQUEST_TIMEOUT, "OperationTimedOut"))?
        .map_err(|_| Error(StatusCode::PAYLOAD_TOO_LARGE, "RequestBodyTooLarge"))
}

pub fn finish(parts: &Parts, body: &Body, mut response: Response) -> Response {
    // An early rejection leaves the body untouched; a failed read may leave bytes on the wire.
    if !body.is_end_stream()
        || matches!(
            response.status(),
            StatusCode::PAYLOAD_TOO_LARGE | StatusCode::REQUEST_TIMEOUT
        )
    {
        response
            .headers_mut()
            .insert("connection", "close".parse().unwrap());
    }
    let headers = response.headers_mut();
    if let Some(id) = parts.headers.get("x-ms-client-request-id")
        && (1..=1024).contains(&id.len())
        && id.as_bytes().iter().all(|b| (b' '..=b'~').contains(b))
    {
        headers.insert("x-ms-client-request-id", id.clone());
    }
    headers.insert(
        "x-ms-request-id",
        Uuid::new_v4().to_string().parse().unwrap(),
    );
    headers.insert("x-ms-version", "2023-11-03".parse().unwrap());
    response
}

pub fn valid_name(name: &str) -> bool {
    (3..=63).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub struct Xml<'a>(pub &'a str);

impl fmt::Display for Xml<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut start = 0;
        for (i, byte) in self.0.bytes().enumerate() {
            let escaped = match byte {
                b'&' => "&amp;",
                b'<' => "&lt;",
                b'>' => "&gt;",
                b'"' => "&quot;",
                b'\r' => "&#13;",
                _ => continue,
            };
            f.write_str(&self.0[start..i])?;
            f.write_str(escaped)?;
            start = i + 1;
        }
        f.write_str(&self.0[start..])
    }
}
