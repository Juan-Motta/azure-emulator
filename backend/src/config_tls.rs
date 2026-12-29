use axum::{
    Router,
    http::{HeaderMap, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use hyper::server::conn::http1;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use sha2::{Digest, Sha256};
use std::{
    error::Error,
    io,
    path::Path,
    time::{Duration, SystemTime},
};
use tokio::{net::TcpListener, time::timeout};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};

pub fn acceptor(cert: &Path, key: &Path) -> Result<TlsAcceptor, Box<dyn Error>> {
    let cert = CertificateDer::from_pem_file(cert)?;
    let key = PrivateKeyDer::from_pem_file(key)?;
    let config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)?;
    Ok(TlsAcceptor::from(std::sync::Arc::new(config)))
}

pub async fn serve(listener: TcpListener, tls: TlsAcceptor, app: Router) -> io::Result<()> {
    const WAIT: Duration = Duration::from_secs(10);
    loop {
        let (socket, _) = listener.accept().await?;
        let tls = tls.clone();
        let service = TowerToHyperService::new(app.clone());
        tokio::spawn(async move {
            let Ok(Ok(stream)) = timeout(WAIT, tls.accept(socket)).await else {
                return;
            };
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(WAIT)
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

pub fn vault_challenge(headers: &HeaderMap, host: &str) -> Option<Response> {
    if unique(headers, "host") != Some(host) {
        return Some(StatusCode::BAD_REQUEST.into_response());
    }
    if unique(headers, "authorization") == Some("Bearer local-token") {
        return None;
    }
    Some(vault_unauthorized(
        "https://login.microsoftonline.com/common",
    ))
}

pub fn vault_unauthorized(authority: &str) -> Response {
    let challenge =
        format!(r#"Bearer authorization="{authority}", resource="https://vault.azure.net""#);
    (
        StatusCode::UNAUTHORIZED,
        [
            (header::WWW_AUTHENTICATE, challenge),
            (header::CONTENT_TYPE, "application/json".to_owned()),
        ],
        r#"{"error":{"code":"Unauthorized","message":"Local credential required"}}"#,
    )
        .into_response()
}

pub(crate) fn unique<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let values = headers.get_all(name);
    let mut values = values.iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

pub fn signed(parts: &Parts, body: &[u8], host: &str) -> bool {
    verify(parts, body, host).is_some()
}

fn verify(parts: &Parts, body: &[u8], host: &str) -> Option<()> {
    let header = |name: &str| unique(&parts.headers, name);
    if header("host")? != host {
        return None;
    }
    let auth = header("authorization")?;
    let signed = auth.strip_prefix("HMAC-SHA256 Credential=local&SignedHeaders=")?;
    let (date_header, signature) = signed.split_once(";host;x-ms-content-sha256&Signature=")?;
    if !matches!(date_header, "date" | "x-ms-date") {
        return None;
    }
    let date = header(date_header)?;
    // The Python SDK signs a month-first timestamp with fractional seconds.
    let timestamp = httpdate::parse_http_date(date).ok().or_else(|| {
        chrono::NaiveDateTime::parse_from_str(date, "%b, %d %Y %H:%M:%S%.f GMT")
            .ok()
            .map(|t| t.and_utc().into())
    })?;
    let now = SystemTime::now();
    let delta = now
        .duration_since(timestamp)
        .unwrap_or_else(|e| e.duration());
    let hash = STANDARD.encode(Sha256::digest(body));
    if delta.as_secs() > 900 || header("x-ms-content-sha256")? != hash {
        return None;
    }
    let target = parts.uri.path_and_query()?;
    let mut mac = Hmac::<Sha256>::new_from_slice(b"local").ok()?;
    mac.update(format!("{}\n{target}\n{date};{host};{hash}", parts.method).as_bytes());
    mac.verify_slice(&STANDARD.decode(signature).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{Method, Request};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use hmac::{Hmac, Mac};
    use sha2::{Digest, Sha256};
    use std::time::{Duration, SystemTime};

    const HOST: &str = "127.0.0.1:8461";
    const BODY: &[u8] = br#"{"value":"demo"}"#;

    fn fixture(header: &str, date: &str) -> Parts {
        let hash = STANDARD.encode(Sha256::digest(BODY));
        let mut mac = Hmac::<Sha256>::new_from_slice(b"local").unwrap();
        mac.update(format!("PUT\n/kv/a%2Fb?label=one\n{date};127.0.0.1:8461;{hash}").as_bytes());
        let signature = STANDARD.encode(mac.finalize().into_bytes());
        let auth = format!(
            "HMAC-SHA256 Credential=local&SignedHeaders={header};host;x-ms-content-sha256&Signature={signature}"
        );
        Request::put("/kv/a%2Fb?label=one")
            .header("host", HOST)
            .header(header, date)
            .header("x-ms-content-sha256", hash)
            .header("authorization", auth)
            .body(())
            .unwrap()
            .into_parts()
            .0
    }

    #[test]
    fn binds_request_and_body() {
        let date = httpdate::fmt_http_date(SystemTime::now());
        let mut parts = fixture("x-ms-date", &date);
        assert!(signed(&parts, BODY, HOST));
        assert!(!signed(&parts, b"{}", HOST));
        assert!(!signed(&parts, BODY, "127.0.0.1:8462"));
        parts.method = Method::GET;
        assert!(!signed(&parts, BODY, HOST));
        parts.method = Method::PUT;
        parts.uri = "/kv/a%2Fb?label=two".parse().unwrap();
        assert!(!signed(&parts, BODY, HOST));
        parts.uri = "/kv/a/b?label=one".parse().unwrap();
        assert!(!signed(&parts, BODY, HOST));
    }

    #[test]
    fn rejects_bad_or_ambiguous_headers() {
        let date = httpdate::fmt_http_date(SystemTime::now());
        let mut bad = fixture("date", &date);
        let auth = bad.headers["authorization"].to_str().unwrap();
        let (prefix, _) = auth.split_once("&Signature=").unwrap();
        let forged = format!("{prefix}&Signature={}", STANDARD.encode([0; 32]));
        bad.headers.insert("authorization", forged.parse().unwrap());
        assert!(!signed(&bad, BODY, HOST));
        for name in ["host", "authorization", "date", "x-ms-content-sha256"] {
            let mut parts = fixture("date", &date);
            assert!(signed(&parts, BODY, HOST));
            parts.headers.append(name, "invalid".parse().unwrap());
            assert!(!signed(&parts, BODY, HOST));
            parts.headers.insert(name, "invalid".parse().unwrap());
            assert!(!signed(&parts, BODY, HOST));
        }
    }

    #[test]
    fn python_timestamp_and_clock_skew() {
        let now = SystemTime::now();
        let utc: chrono::DateTime<chrono::Utc> = now.into();
        let date = utc.format("%b, %d %Y %H:%M:%S%.6f GMT").to_string();
        assert!(signed(&fixture("date", &date), BODY, HOST));
        let skew = Duration::from_secs(910);
        for time in [now - skew, now + skew] {
            assert!(!signed(
                &fixture("date", &httpdate::fmt_http_date(time)),
                BODY,
                HOST
            ));
        }
    }

    #[test]
    fn vault_requires_the_local_token_and_exact_host() {
        use axum::http::HeaderMap;
        let mut headers = HeaderMap::new();
        let host = "127.0.0.1:8123";
        headers.insert("host", host.parse().unwrap());
        let challenge = vault_challenge(&headers, host).unwrap();
        assert_eq!(challenge.status(), 401);
        assert!(
            challenge.headers()["www-authenticate"]
                .to_str()
                .unwrap()
                .contains("https://vault.azure.net")
        );
        headers.insert("authorization", "Bearer other".parse().unwrap());
        assert_eq!(vault_challenge(&headers, host).unwrap().status(), 401);
        headers.insert("authorization", "Bearer local-token".parse().unwrap());
        assert!(vault_challenge(&headers, host).is_none());
        assert_eq!(
            vault_challenge(&headers, "127.0.0.1:8124")
                .unwrap()
                .status(),
            400
        );
        headers.append("authorization", "Bearer other".parse().unwrap());
        assert_eq!(vault_challenge(&headers, host).unwrap().status(), 401);
    }
}
