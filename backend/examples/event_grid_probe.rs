//! Loopback wire assertions for fixed SDK fixtures, not a general topic service.
#[allow(dead_code)]
#[path = "../src/config_tls.rs"]
mod config_tls;

use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, Uri, header},
    routing::post,
};
use serde_json::Value;
use std::{env, error::Error, net::Ipv4Addr, path::PathBuf};
use tokio::net::TcpListener;

#[path = "../src/event_grid/query.rs"]
mod query;

fn matches_fixture(events: &[Value], cloud: bool, sdk: &str) -> bool {
    let first = match events.len() {
        1 => 1,
        2 => 2,
        _ => return false,
    };
    events.iter().enumerate().all(|(index, event)| {
        event["id"].as_str().is_some_and(|id| !id.is_empty())
            && event["data"]["sdk"] == sdk
            && event["data"]["n"] == first + index
            && if cloud {
                event["specversion"] == "1.0"
                    && event["source"] == "/orders"
                    && event["type"] == "Order.Created"
            } else {
                event["subject"] == "/orders"
                    && event["eventType"] == "Order.Created"
                    && event["dataVersion"] == "1"
                    && event["eventTime"]
                        .as_str()
                        .is_some_and(|time| chrono::DateTime::parse_from_rfc3339(time).is_ok())
            }
    })
}

async fn publish(
    State(cloud): State<bool>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let mut keys = headers.get_all("aeg-sas-key").iter();
    if keys.next().is_none_or(|key| key != "local-key") || keys.next().is_some() {
        return StatusCode::UNAUTHORIZED;
    }
    let expected = if cloud {
        "application/cloudevents-batch+json"
    } else {
        "application/json"
    };
    let media = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next());
    if !query::valid_query(&uri, cloud) || media != Some(expected) {
        return StatusCode::BAD_REQUEST;
    }
    let Ok(events) = serde_json::from_slice::<Vec<Value>>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    let Some(sdk) = events.first().and_then(|e| e["data"]["sdk"].as_str()) else {
        return StatusCode::BAD_REQUEST;
    };
    if !matches_fixture(&events, cloud, sdk) {
        return StatusCode::BAD_REQUEST;
    }
    // The harness compares these receipts after each run. Never log keys or payloads.
    match sdk {
        "python" | "javascript" | "dotnet" => println!("{sdk} {}", events.len()),
        "rest" => (),
        _ => return StatusCode::BAD_REQUEST,
    }
    StatusCode::OK
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let cloud = match env::var("PROBE_SCHEMA")?.as_str() {
        "CloudEvent" => true,
        "EventGrid" => false,
        _ => return Err("expected CloudEvent or EventGrid".into()),
    };
    let mut args = env::args_os().skip(1).map(PathBuf::from);
    let cert = args.next().ok_or("missing certificate")?;
    let key = args.next().ok_or("missing private key")?;
    let tls = config_tls::acceptor(&cert, &key)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    println!("{}", listener.local_addr()?.port());
    let app = Router::new()
        .route("/api/events", post(publish))
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .with_state(cloud);
    config_tls::serve(listener, tls, app).await?;
    Ok(())
}
