use crate::{auth, blob, cosmos, event_grid, queue, service_bus, table};
use axum::{
    Router,
    extract::{Request, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use sqlx::SqlitePool;
use std::sync::Arc;
use tokio::sync::watch;

struct Portal {
    db: SqlitePool,
    host: String,
    config: String,
    cosmos_host: Option<String>,
    bus: Option<service_bus::Broker>,
    grid: Option<watch::Sender<()>>,
}

pub fn router(
    db: SqlitePool,
    host: String,
    (blob, queue, table): (String, String, String),
    cosmos_host: Option<String>,
    bus: Option<(String, service_bus::Broker)>,
    grid: Option<(String, watch::Sender<()>)>,
) -> Router {
    let mut config = serde_json::json!({
        "account": auth::ACCOUNT,
        "key": auth::KEY,
        "blob": blob,
        "queue": queue,
        "table": table,
    });
    if let Some(address) = &cosmos_host {
        config["cosmos"] = format!("https://{address}").into();
    }
    let bus = bus.map(|(address, broker)| {
        config["servicebus"] = address.into();
        broker
    });
    let grid = grid.map(|(address, published)| {
        config["eventgrid"] = address.into();
        published
    });
    Router::new().fallback(handle).with_state(Arc::new(Portal {
        db,
        host,
        config: config.to_string(),
        cosmos_host,
        bus,
        grid,
    }))
}

async fn handle(State(portal): State<Arc<Portal>>, request: Request) -> Response {
    let response = dispatch(&portal, request)
        .await
        .unwrap_or_else(IntoResponse::into_response);
    let policy = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob:; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'";
    (
        [
            ("content-security-policy", policy),
            ("x-content-type-options", "nosniff"),
            ("cache-control", "no-store"),
        ],
        response,
    )
        .into_response()
}

async fn dispatch(portal: &Portal, request: Request) -> Result<Response, StatusCode> {
    let headers = request.headers();
    let matches = |name: &'static str, expected: &str| {
        let values = headers.get_all(name);
        let mut values = values.iter();
        values.next().is_some_and(|v| v == expected) && values.next().is_none()
    };
    if !matches("host", &portal.host)
        || (headers.contains_key("origin")
            && !matches("origin", &format!("http://{}", portal.host)))
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let path = request.uri().path();
    if path.starts_with("/api/") && !matches("x-azemu-portal", "1") {
        return Err(StatusCode::FORBIDDEN);
    }
    if path == "/api/eventgrid" {
        let published = portal.grid.as_ref().ok_or(StatusCode::NOT_FOUND)?;
        return event_grid::from_portal(&portal.db, published, request).await;
    }
    if path == "/api/servicebus" {
        let broker = portal.bus.as_ref().ok_or(StatusCode::NOT_FOUND)?;
        return service_bus::from_portal(broker, request).await;
    }
    if path.starts_with("/api/cosmos/") {
        let host = portal.cosmos_host.as_deref().ok_or(StatusCode::NOT_FOUND)?;
        return cosmos::from_portal(&portal.db, host, request).await;
    }
    if path.starts_with("/api/blob/") {
        return forward(portal, request, Service::Blob).await;
    }
    if path.starts_with("/api/queue/") {
        return forward(portal, request, Service::Queue).await;
    }
    if path.starts_with("/api/table/") {
        return forward(portal, request, Service::Table).await;
    }
    if request.method() != Method::GET {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    let (mime, bytes): (_, &[u8]) = match path {
        "/" => (
            "text/html; charset=utf-8",
            include_bytes!("../../frontend/index.html"),
        ),
        "/styles.css" => ("text/css", include_bytes!("../../frontend/styles.css")),
        "/app.js" => ("text/javascript", include_bytes!("../../frontend/app.js")),
        "/api.js" => ("text/javascript", include_bytes!("../../frontend/api.js")),
        "/blob.js" => ("text/javascript", include_bytes!("../../frontend/blob.js")),
        "/eventgrid.js" => (
            "text/javascript",
            include_bytes!("../../frontend/eventgrid.js"),
        ),
        "/servicebus.js" => (
            "text/javascript",
            include_bytes!("../../frontend/servicebus.js"),
        ),
        "/queue.js" => ("text/javascript", include_bytes!("../../frontend/queue.js")),
        "/table.js" => ("text/javascript", include_bytes!("../../frontend/table.js")),
        "/table-view.js" => (
            "text/javascript",
            include_bytes!("../../frontend/table-view.js"),
        ),
        "/cosmos.js" => (
            "text/javascript",
            include_bytes!("../../frontend/cosmos.js"),
        ),
        "/cosmos-view.js" => (
            "text/javascript",
            include_bytes!("../../frontend/cosmos-view.js"),
        ),
        "/i18n.js" => ("text/javascript", include_bytes!("../../frontend/i18n.js")),
        "/ui.js" => ("text/javascript", include_bytes!("../../frontend/ui.js")),
        "/api/config" => {
            return Ok((
                [("content-type", "application/json")],
                portal.config.clone(),
            )
                .into_response());
        }
        _ => return Err(StatusCode::NOT_FOUND),
    };
    Ok(([("content-type", mime)], bytes).into_response())
}

enum Service {
    Blob,
    Queue,
    Table,
}

async fn forward(
    portal: &Portal,
    request: Request,
    service: Service,
) -> Result<Response, StatusCode> {
    let (mut parts, body) = request.into_parts();
    match parts.method {
        Method::GET | Method::PUT | Method::DELETE => (),
        Method::HEAD if !matches!(service, Service::Table) => (),
        Method::POST if !matches!(service, Service::Blob) => (),
        _ => return Err(StatusCode::METHOD_NOT_ALLOWED),
    }
    let target = parts
        .uri
        .path_and_query()
        .and_then(|v| v.as_str().splitn(4, '/').nth(3))
        .ok_or(StatusCode::BAD_REQUEST)?;
    parts.uri = format!("/{}/{target}", auth::ACCOUNT)
        .parse()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    // Fetch adds its own cache policy; it is not a stored blob property.
    parts.headers.remove("cache-control");
    if matches!(service, Service::Table) {
        auth::sign_table(&mut parts).ok_or(StatusCode::BAD_REQUEST)?;
        parts.extensions.insert(table::FromPortal);
    } else {
        auth::sign_storage(&mut parts).ok_or(StatusCode::BAD_REQUEST)?;
        if matches!(service, Service::Queue) {
            parts.extensions.insert(queue::FromPortal);
        }
    }
    let state = State(portal.db.clone());
    let request = Request::from_parts(parts, body);
    let mut response = match service {
        Service::Queue => queue::handle(state, request).await,
        Service::Table => table::handle(state, request).await,
        Service::Blob => blob::handle(state, request).await,
    };
    let headers = response.headers_mut();
    // Browser fetch must return the stored bytes, not transparently decompressed data.
    for (name, property) in [
        ("content-encoding", "x-azemu-content-encoding"),
        ("content-disposition", "x-azemu-content-disposition"),
        ("cache-control", "x-azemu-cache-control"),
    ] {
        if let Some(value) = headers.remove(name) {
            headers.insert(property, value);
        }
    }
    headers.remove("x-ms-client-request-id");
    Ok(response)
}
