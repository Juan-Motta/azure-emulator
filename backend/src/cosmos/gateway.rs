use crate::config_tls;
use axum::{
    body::HttpBody,
    extract::{Request, State},
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use sha2::Sha256;
use std::time::SystemTime;
use uuid::Uuid;

const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";

pub(super) fn mac(parts: &Parts, kind: &str, link: &str, date: &str) -> Hmac<Sha256> {
    let verb = parts.method.as_str().to_ascii_lowercase();
    let mut mac = Hmac::<Sha256>::new_from_slice(KEY).expect("HMAC accepts any key length");
    mac.update(format!("{verb}\n{kind}\n{link}\n{}\n\n", date.to_ascii_lowercase()).as_bytes());
    mac
}

fn signed(parts: &Parts, kind: &str, link: &str) -> Option<()> {
    let headers = &parts.headers;
    let date = config_tls::unique(headers, "x-ms-date")?;
    let timestamp = httpdate::parse_http_date(date).ok()?;
    let age = SystemTime::now()
        .duration_since(timestamp)
        .unwrap_or_else(|e| e.duration());
    if age.as_secs() > 900 {
        return None;
    }
    let token = percent_decode_str(config_tls::unique(headers, "authorization")?)
        .decode_utf8()
        .ok()?;
    let signature = token.strip_prefix("type=master&ver=1.0&sig=")?;
    mac(parts, kind, link, date)
        .verify_slice(&STANDARD.decode(signature).ok()?)
        .ok()
}

pub fn authorize(host: &str, parts: &Parts, kind: &str, link: &str) -> Result<(), StatusCode> {
    if parts.uri.query().is_some()
        || config_tls::unique(&parts.headers, "host") != Some(host)
        || config_tls::unique(&parts.headers, "x-ms-version")
            .is_none_or(|v| v.trim().is_empty() || v.contains(','))
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    signed(parts, kind, link).ok_or(StatusCode::UNAUTHORIZED)
}

pub fn respond(parts: &Parts, result: Result<Response, StatusCode>) -> Response {
    let mut response = result.unwrap_or_else(|status| {
        let code = status.canonical_reason().unwrap_or("Error");
        json_response(
            status,
            json!({"code":code.replace(' ', ""), "message":code}),
        )
    });
    let activity_id = config_tls::unique(&parts.headers, "x-ms-activity-id")
        .filter(|id| !id.trim().is_empty())
        .map_or_else(|| Uuid::new_v4().to_string(), str::to_owned);
    response
        .headers_mut()
        .insert("x-ms-activity-id", activity_id.parse().unwrap());
    response
}

pub fn json_response(status: StatusCode, value: Value) -> Response {
    (
        status,
        [("content-type", "application/json")],
        value.to_string(),
    )
        .into_response()
}

pub async fn account(State(host): State<String>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let result = if parts.method != "GET" || parts.uri.path() != "/" || !body.is_end_stream() {
        Err(StatusCode::BAD_REQUEST)
    } else {
        authorize(&host, &parts, "", "").map(|_| {
            let local =
                json!({"name":"Local","databaseAccountEndpoint":format!("https://{host}/")});
            json_response(
                StatusCode::OK,
                json!({
                    "id":"azemu",
                    "queryEngineConfiguration":r#"{"maxSqlQueryInputLength":65536}"#,
                    "userConsistencyPolicy":{"defaultConsistencyLevel":"Session"},
                    "enableMultipleWriteLocations":false,
                    "readableLocations":[local],
                    "writableLocations":[local]
                }),
            )
        })
    };
    respond(&parts, result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use std::time::Duration;

    const HOST: &str = "127.0.0.1:8081";

    fn request(date: &str) -> Request {
        let mut mac = Hmac::<Sha256>::new_from_slice(KEY).unwrap();
        mac.update(format!("get\n\n\n{}\n\n", date.to_ascii_lowercase()).as_bytes());
        let signature = STANDARD.encode(mac.finalize().into_bytes());
        Request::get("/")
            .header("host", HOST)
            .header("x-ms-version", "2020-07-15")
            .header("x-ms-date", date)
            .header(
                "authorization",
                format!("type=master&ver=1.0&sig={signature}"),
            )
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn requires_one_nonblank_version() {
        let date = httpdate::fmt_http_date(SystemTime::now());
        for versions in [&[][..], &[""], &["  "], &["a,b"], &["a", "b"]] {
            let mut req = request(&date);
            req.headers_mut().remove("x-ms-version");
            for version in versions {
                req.headers_mut()
                    .append("x-ms-version", version.parse().unwrap());
            }
            assert_eq!(account(State(HOST.into()), req).await.status(), 400);
        }
    }

    #[tokio::test]
    async fn echoes_or_generates_activity_id() {
        let date = httpdate::fmt_http_date(SystemTime::now());
        let id = Uuid::new_v4().to_string();
        let mut req = request(&date);
        req.headers_mut()
            .insert("x-ms-activity-id", id.parse().unwrap());
        let response = account(State(HOST.into()), req).await;
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["x-ms-activity-id"], id);
        let generated = account(State(HOST.into()), request(&date)).await;
        Uuid::parse_str(generated.headers()["x-ms-activity-id"].to_str().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn rejects_missing_auth_and_invalid_or_stale_dates() {
        let now = SystemTime::now();
        let hour = Duration::from_secs(3600);
        let mut unsigned = request(&httpdate::fmt_http_date(now));
        unsigned.headers_mut().remove("authorization");
        for req in [
            unsigned,
            request("invalid"),
            request(&httpdate::fmt_http_date(now - hour)),
            request(&httpdate::fmt_http_date(now + hour)),
        ] {
            assert_eq!(account(State(HOST.into()), req).await.status(), 401);
        }
    }
}
