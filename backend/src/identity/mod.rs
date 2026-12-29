mod store;
mod token;

pub use token::Verifier;
pub const VAULT: &str = "https://vault.azure.net";
pub const CONFIG: [&str; 2] = ["https://azconfig.io", "https://appconfig.azure.com"];

use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use sqlx::SqlitePool;
use std::{collections::HashMap, path::Path, sync::Arc};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const TTL: u64 = 300;
const TENANT: &str = "00000000-0000-0000-0000-000000000001";

#[derive(Clone, Copy, clap::ValueEnum, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    None,
    Reader,
    Writer,
}

impl Role {
    pub fn allows(self, method: &Method) -> bool {
        match self {
            Self::None => false,
            Self::Reader => method == Method::GET,
            Self::Writer => true,
        }
    }
}

#[derive(clap::Args, serde::Serialize, serde::Deserialize)]
pub struct Roles {
    /// Key Vault Secrets access
    #[arg(long)]
    pub vault: Role,
    /// App Configuration access
    #[arg(long)]
    pub app_config: Role,
}

struct Authority {
    host: String,
    db: SqlitePool,
    signer: token::Signer,
}

pub fn bearer(headers: &axum::http::HeaderMap) -> Option<&str> {
    let (scheme, token) = crate::config_tls::unique(headers, "authorization")?.split_once(' ')?;
    scheme.eq_ignore_ascii_case("Bearer").then_some(token)
}

pub async fn create_app(dir: &Path, roles: Roles) -> Result<Value> {
    let db = store::open(dir).await?;
    let (id, secret) = store::create_app(&db, roles).await?;
    Ok(json!({"tenant_id": TENANT, "client_id": id, "client_secret": secret}))
}

pub async fn set_roles(dir: &Path, id: &str, roles: Roles) -> Result<()> {
    let db = store::open(dir).await?;
    store::set_roles(&db, id, roles).await
}

pub async fn router(dir: &Path, host: String) -> Result<(Router, Arc<Verifier>)> {
    let db = store::open(dir).await?;
    let der = store::signing_key(&db, token::generate).await?;
    let signer = token::Signer::new(&der, format!("https://{host}/{TENANT}/v2.0"))?;
    let verifier = signer.verifier.clone();
    let router = Router::new()
        .fallback(handle)
        .with_state(Arc::new(Authority { host, db, signer }));
    Ok((router, verifier))
}

fn reply(status: StatusCode, value: Value) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        value.to_string(),
    )
        .into_response()
}

fn error(code: &str) -> Response {
    reply(
        StatusCode::BAD_REQUEST,
        json!({"error": code, "error_description": code}),
    )
}

async fn handle(State(authority): State<Arc<Authority>>, req: Request) -> Response {
    let host = &authority.host;
    if !req
        .headers()
        .get(header::HOST)
        .is_some_and(|v| v == host.as_str())
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let base = format!("https://{host}/{TENANT}");
    let path = req.uri().path();
    if req.method() == Method::GET
        && path == format!("/{TENANT}/v2.0/.well-known/openid-configuration")
    {
        return reply(
            StatusCode::OK,
            json!({
                "jwks_uri": format!("{base}/discovery/v2.0/keys"),
                "issuer": format!("{base}/v2.0"),
                "authorization_endpoint": format!("{base}/oauth2/v2.0/authorize"),
                "token_endpoint": format!("{base}/oauth2/v2.0/token"),
                "grant_types_supported": ["client_credentials"],
                "token_endpoint_auth_methods_supported": ["client_secret_post"]
            }),
        );
    }
    if req.method() == Method::GET && path == format!("/{TENANT}/discovery/v2.0/keys") {
        return reply(StatusCode::OK, authority.signer.jwks());
    }
    if req.method() != Method::POST || path != format!("/{TENANT}/oauth2/v2.0/token") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(';').next() == Some("application/x-www-form-urlencoded"))
    {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    // Only client_secret_post is supported. Never accept a second credential.
    if req.headers().contains_key(header::AUTHORIZATION) {
        return error("invalid_request");
    }
    let Ok(body) = to_bytes(req.into_body(), 8192).await else {
        return error("invalid_request");
    };
    let mut form = HashMap::new();
    for (key, value) in form_urlencoded::parse(&body) {
        if form.insert(key, value).is_some() {
            return error("invalid_request");
        }
    }
    let field = |name: &str| form.get(name).map(|v| v.as_ref());
    if form.contains_key("client_assertion")
        || form.contains_key("client_assertion_type")
        || ["grant_type", "client_id", "client_secret", "scope"]
            .iter()
            .any(|key| field(key).is_none_or(str::is_empty))
    {
        return error("invalid_request");
    }
    if field("grant_type") != Some("client_credentials") {
        return error("unsupported_grant_type");
    }
    let client_id = &form["client_id"];
    let roles = match store::authenticate(&authority.db, client_id, &form["client_secret"]).await {
        Ok(Some(roles)) => roles,
        Ok(None) => return error("invalid_client"),
        Err(_) => return server_error(),
    };
    let Some(audience) = form["scope"]
        .strip_suffix("/.default")
        .filter(|aud| *aud == VAULT || CONFIG.contains(aud))
    else {
        return error("invalid_scope");
    };
    let role = if audience == VAULT {
        roles.vault
    } else {
        roles.app_config
    };
    let Ok(token) = authority.signer.issue(client_id, audience, role) else {
        return server_error();
    };
    reply(
        StatusCode::OK,
        json!({
            "token_type": "Bearer", "expires_in": TTL, "access_token": token
        }),
    )
}

fn server_error() -> Response {
    reply(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "server_error"}),
    )
}
