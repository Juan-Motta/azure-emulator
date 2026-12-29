//! Loopback-only SDK probe. All values and credentials are public test fixtures.
#[path = "../src/config_tls.rs"]
mod config_tls;

use axum::{
    Router,
    body::HttpBody,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;
use std::{error::Error, net::Ipv4Addr, path::PathBuf};
use tokio::net::TcpListener;

fn json_response(value: serde_json::Value) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        value.to_string(),
    )
        .into_response()
}

async fn read(State(host): State<String>, req: Request) -> Response {
    if req.method() != "GET"
        || !req.body().is_end_stream()
        || !req
            .headers()
            .get(header::HOST)
            .is_some_and(|v| v == host.as_str())
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match req.uri().path() {
        "/secrets/demo" | "/secrets/demo/" => {
            if let Some(response) = config_tls::vault_challenge(req.headers(), &host) {
                return response;
            }
            json_response(json!({
                "value": "sample-secret",
                "id": format!("https://{host}/secrets/demo/00000000000000000000000000000001"),
                "attributes": {"enabled": true}
            }))
        }
        "/kv/demo" => {
            if !config_tls::signed(&req.into_parts().0, &[], &host) {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            json_response(json!({
                "key": "demo", "value": "sample-setting", "label": null,
                "etag": "local", "locked": false, "tags": {}
            }))
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let cert = PathBuf::from(args.next().ok_or("missing certificate")?);
    let key = PathBuf::from(args.next().ok_or("missing private key")?);
    let tls = config_tls::acceptor(&cert, &key)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let address = listener.local_addr()?;
    println!("{}", address.port());
    let app = Router::new().fallback(read).with_state(address.to_string());
    config_tls::serve(listener, tls, app).await?;
    Ok(())
}
