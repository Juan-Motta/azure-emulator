mod app_config;
mod auth;
mod blob;
mod config_tls;
mod cosmos;
mod deployment;
mod event_grid;
mod identity;
mod portal;
mod queue;
mod secrets;
mod service_bus;
mod storage;
mod store;
mod table;
mod testing;

use axum::Router;
use clap::{Parser, Subcommand};
use futures_util::FutureExt;
use std::{io, net::Ipv4Addr, num::NonZeroUsize, path::PathBuf, process::ExitCode, sync::Arc};
use tokio::net::TcpListener;

#[derive(Parser)]
#[command(version, about = "Run Azure services locally for development")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Manage local development identities
    #[command(subcommand)]
    Identity(Identity),
    /// Create missing Storage resources from a local ARM JSON or Bicep template (requires Bicep CLI for .bicep)
    Deploy {
        /// Path to an ARM JSON or Bicep template
        template: PathBuf,
        /// Show missing and existing resources without modifying storage
        #[arg(long)]
        preview: bool,
        /// Optional ARM JSON parameter file
        #[arg(long)]
        parameters: Option<PathBuf>,
        /// Directory for the persistent local database
        #[arg(long, default_value = ".azemu")]
        data_dir: PathBuf,
    },
    /// Start the Blob endpoint (IPv4 loopback by default)
    Start(Box<Start>),
}

#[derive(Subcommand)]
enum Identity {
    /// Register an application and print its generated credentials once as JSON
    CreateApp {
        /// Vault access. With either role set, omitted roles are none. Without flags both are writer.
        #[arg(long)]
        vault: Option<identity::Role>,
        /// App Configuration access (same defaults as --vault)
        #[arg(long)]
        app_config: Option<identity::Role>,
        /// Directory shared with start --identity-port
        #[arg(long, default_value = ".azemu")]
        data_dir: PathBuf,
    },
    /// Replace both service roles for newly issued tokens
    SetRoles {
        client_id: String,
        #[command(flatten)]
        roles: identity::Roles,
        /// Directory shared with start --identity-port
        #[arg(long, default_value = ".azemu")]
        data_dir: PathBuf,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Output {
    Text,
    Json,
}

#[derive(clap::Args)]
#[command(group(clap::ArgGroup::new("https").args(["app_config_port", "vault_port", "cosmos_port", "event_grid_port", "identity_port"]).multiple(true)))]
struct Start {
    /// Container only: listen on all IPv4 interfaces for Storage and portal; publish ports to 127.0.0.1
    #[arg(long)]
    docker: bool,
    /// Use temporary storage and choose free ports unless explicitly set
    #[arg(long, conflicts_with = "data_dir")]
    ephemeral: bool,
    /// Run a test command with AZEMU_ENDPOINTS JSON and return its exit status (put last)
    #[arg(long, requires = "ephemeral", conflicts_with = "output", num_args = 1.., allow_hyphen_values = true, value_name = "COMMAND")]
    run: Vec<std::ffi::OsString>,
    /// Fail the first N authenticated Blob requests with 503 ServerBusy
    #[arg(long, requires = "ephemeral", value_name = "N")]
    fail_blob: Option<NonZeroUsize>,
    /// Enable Queue and fail its first N authenticated requests with 503 ServerBusy
    #[arg(long, requires = "ephemeral", value_name = "N")]
    fail_queue: Option<NonZeroUsize>,
    /// Enable Table and fail its first N authenticated requests with 503 ServerBusy
    #[arg(long, requires = "ephemeral", value_name = "N")]
    fail_table: Option<NonZeroUsize>,
    /// Seed temporary Storage, App Configuration, Vault secrets, Cosmos DB and Service Bus from version 1 JSON (16 MiB, 1000 resources, 10000 records, 100000 fields)
    #[arg(long, requires = "ephemeral")]
    fixtures: Option<PathBuf>,
    /// Print endpoint URLs as lines or one JSON object
    #[arg(long, value_enum, default_value = "text")]
    output: Output,
    /// Deploy an ARM JSON or Bicep template before serving requests
    #[arg(long)]
    template: Option<PathBuf>,
    /// ARM JSON parameter file for --template
    #[arg(long, requires = "template")]
    parameters: Option<PathBuf>,
    /// Blob port (default 10000; 0 selects an available port)
    #[arg(long)]
    port: Option<u16>,
    /// Also start Queue Storage on this port (e.g. 10001; 0 selects an available port)
    #[arg(long)]
    queue_port: Option<u16>,
    /// Also start Table Storage on this port (e.g. 10002; 0 selects an available port)
    #[arg(long)]
    table_port: Option<u16>,
    /// Persistent Service Bus AMQP queues on loopback (typically 5672)
    #[arg(long)]
    service_bus_port: Option<u16>,
    /// Local Service Bus HTTP administration port (typically 5300)
    #[arg(long, requires = "service_bus_port")]
    service_bus_admin_port: Option<u16>,
    /// Serve App Configuration over HTTPS (0 selects an available port)
    #[arg(long, requires_all = ["tls_cert", "tls_key"])]
    app_config_port: Option<u16>,
    /// Serve Key Vault Secrets over HTTPS (0 selects an available port)
    #[arg(long, requires_all = ["tls_cert", "tls_key"])]
    vault_port: Option<u16>,
    /// Serve Cosmos DB for NoSQL over HTTPS Gateway (0 selects an available port)
    #[arg(long, requires_all = ["tls_cert", "tls_key"])]
    cosmos_port: Option<u16>,
    /// Serve Event Grid custom topics over HTTPS (0 selects an available port)
    #[arg(long, requires_all = ["tls_cert", "tls_key"])]
    event_grid_port: Option<u16>,
    /// Create Event Grid topics and webhook subscriptions with optional filters and dead-letter containers from JSON
    #[arg(long, requires = "event_grid_port", value_name = "FILE")]
    event_grid_topics: Option<PathBuf>,
    /// PEM CA certificate for local HTTPS Event Grid webhooks
    #[arg(long, requires = "event_grid_port", value_name = "FILE")]
    event_grid_webhook_ca: Option<PathBuf>,
    /// Issue local application tokens over HTTPS (0 selects an available port)
    #[arg(long, requires_all = ["tls_cert", "tls_key"])]
    identity_port: Option<u16>,
    /// PEM server certificate for enabled HTTPS services
    #[arg(long, requires = "https")]
    tls_cert: Option<PathBuf>,
    /// PEM private key for enabled HTTPS services
    #[arg(long, requires = "https")]
    tls_key: Option<PathBuf>,
    /// Serve the local portal and enable Queue (10001) and Table (10002)
    #[arg(long)]
    portal: bool,
    /// Portal port (default 8080; 0 selects an available port)
    #[arg(long, requires = "portal")]
    portal_port: Option<u16>,
    /// Directory for the persistent local database
    #[arg(long, default_value = ".azemu")]
    data_dir: PathBuf,
}

impl Start {
    fn storage_ip(&self) -> Ipv4Addr {
        if self.docker {
            Ipv4Addr::UNSPECIFIED
        } else {
            Ipv4Addr::LOCALHOST
        }
    }
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> Result<ExitCode> {
    // Drop the runtime and its connection tasks before removing temporary data.
    let mut temp = None;
    let result = run(Cli::parse().command, &mut temp);
    if let Some(dir) = temp {
        dir.close()?;
    }
    result
}

fn temporary_storage() -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("azemu-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}

type Shutdown<'a> = std::pin::Pin<&'a mut (dyn Future<Output = io::Result<()>> + 'static)>;

#[tokio::main(flavor = "current_thread")]
async fn run(command: Command, temp: &mut Option<tempfile::TempDir>) -> Result<ExitCode> {
    let mut start = match command {
        Command::Identity(Identity::SetRoles {
            data_dir,
            client_id,
            roles,
        }) => {
            identity::set_roles(&data_dir, &client_id, roles)
                .await
                .map_err(io::Error::other)?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::Identity(Identity::CreateApp {
            data_dir,
            vault,
            app_config,
        }) => {
            let default = if vault.is_none() && app_config.is_none() {
                identity::Role::Writer
            } else {
                identity::Role::None
            };
            let roles = identity::Roles {
                vault: vault.unwrap_or(default),
                app_config: app_config.unwrap_or(default),
            };
            let credentials = identity::create_app(&data_dir, roles)
                .await
                .map_err(io::Error::other)?;
            println!("{credentials}");
            return Ok(ExitCode::SUCCESS);
        }
        Command::Deploy {
            template,
            parameters,
            data_dir,
            preview,
        } => {
            let Some(plan) = deployment::Plan::load(&template, parameters.as_deref(), None).await?
            else {
                return Ok(ExitCode::SUCCESS);
            };
            let changes = if preview {
                plan.preview(&data_dir).await?
            } else {
                plan.apply(&data_dir, false, false).await?.1
            };
            plan.report(&changes, preview);
            return Ok(ExitCode::SUCCESS);
        }
        Command::Start(start) => *start,
    };
    // Register signal handlers before spawning Bicep or creating temporary state.
    // As PID 1 in Docker, the server needs explicit signal handlers to exit.
    let mut stop: Shutdown<'_> = std::pin::pin!(shutdown(start.ephemeral || start.docker));
    if let Some(result) = stop.as_mut().now_or_never() {
        result?;
        return Ok(cancelled(&start));
    }
    let mut plan = if let Some(path) = &start.template {
        let cancel = start.ephemeral.then_some(stop.as_mut());
        let Some(plan) = deployment::Plan::load(path, start.parameters.as_deref(), cancel).await?
        else {
            return Ok(cancelled(&start));
        };
        Some(plan)
    } else {
        None
    };
    let fixtures = if let Some(path) = &start.fixtures {
        let data = deployment::Fixtures::load(path, plan.get_or_insert_default())?;
        if data.has_app_config() && start.app_config_port.is_none() {
            return Err(
                "appConfig fixtures require --app-config-port, --tls-cert and --tls-key".into(),
            );
        }
        if data.has_vault() && start.vault_port.is_none() {
            return Err("vault fixtures require --vault-port, --tls-cert and --tls-key".into());
        }
        if data.has_cosmos() && start.cosmos_port.is_none() {
            return Err("cosmos fixtures require --cosmos-port, --tls-cert and --tls-key".into());
        }
        if data.has_service_bus() {
            start.service_bus_port.get_or_insert(0);
        }
        if data.has_queues() {
            start.queue_port.get_or_insert(0);
        }
        if data.has_tables() {
            start.table_port.get_or_insert(0);
        }
        Some(data)
    } else {
        None
    };
    if start.fail_queue.is_some() {
        start.queue_port.get_or_insert(0);
    }
    if start.fail_table.is_some() {
        start.table_port.get_or_insert(0);
    }
    if start.ephemeral {
        start.data_dir = temp.insert(temporary_storage()?).path().to_owned();
    }
    start_server(start, plan, fixtures, stop).await
}

fn cancelled(start: &Start) -> ExitCode {
    if start.run.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

async fn shutdown(enabled: bool) -> io::Result<()> {
    if !enabled {
        return std::future::pending().await;
    }
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

async fn start_server(
    start: Start,
    plan: Option<deployment::Plan>,
    fixtures: Option<deployment::Fixtures>,
    mut stop: Shutdown<'_>,
) -> Result<ExitCode> {
    let cancellation = cancelled(&start);
    let default_port = |port| if start.ephemeral { 0 } else { port };
    let port = start.port.unwrap_or(default_port(10000));
    let ip = start.storage_ip();
    let blob = TcpListener::bind((ip, port)).await?;
    let portal_default = |port| start.portal.then_some(default_port(port));
    let queue = bind(ip, start.queue_port.or(portal_default(10001))).await?;
    let table = bind(ip, start.table_port.or(portal_default(10002))).await?;
    let portal = bind(ip, start.portal_port.or(portal_default(8080))).await?;
    let tls = match (start.tls_cert, start.tls_key) {
        (Some(cert), Some(key)) => Some(config_tls::acceptor(&cert, &key)?),
        _ => None,
    };
    let bus = bind(Ipv4Addr::LOCALHOST, start.service_bus_port).await?;
    let bus_admin = bind(Ipv4Addr::LOCALHOST, start.service_bus_admin_port).await?;
    let config = bind(Ipv4Addr::LOCALHOST, start.app_config_port).await?;
    let vault = bind(Ipv4Addr::LOCALHOST, start.vault_port).await?;
    let cosmos = bind(Ipv4Addr::LOCALHOST, start.cosmos_port).await?;
    let grid = bind(Ipv4Addr::LOCALHOST, start.event_grid_port).await?;
    let authority = bind(Ipv4Addr::LOCALHOST, start.identity_port).await?;
    let db = match plan {
        Some(plan) => {
            plan.apply(&start.data_dir, queue.is_some(), table.is_some())
                .await?
                .0
        }
        None => open_storage(&start.data_dir, queue.is_some(), table.is_some()).await?,
    };
    if config.is_some() {
        app_config::init(&db).await?;
    }
    if vault.is_some() {
        secrets::init(&db).await?;
    }
    if cosmos.is_some() {
        cosmos::init(&db).await?;
    }
    let hooks = if grid.is_some() {
        event_grid::init(
            &db,
            start.event_grid_topics.as_deref(),
            start.event_grid_webhook_ca.as_deref(),
        )
        .await?
    } else {
        Vec::new()
    };
    let (published, changes) = tokio::sync::watch::channel(());
    let broker = if bus.is_some() {
        Some(
            service_bus::Broker::open(&start.data_dir)
                .await
                .map_err(std::io::Error::other)?,
        )
    } else {
        None
    };
    if let (Some(data), Some(path)) = (fixtures, &start.fixtures) {
        let vault_addr = vault.as_ref().map(TcpListener::local_addr).transpose()?;
        tokio::select! {
            biased;
            result = &mut stop => {
                // Drain outstanding writes before removing the disposable database.
                if let Some(broker) = &broker {
                    broker.close().await;
                }
                db.close().await;
                result?;
                return Ok(cancellation);
            }
            result = data.apply(&db, vault_addr, broker.as_ref()) => result.map_err(|e| format!("{}: {e}", path.display()))?,
        }
    }
    let (identity, verifier) = match authority {
        Some(listener) => {
            let host = listener.local_addr()?.to_string();
            let (app, verifier) = identity::router(&start.data_dir, host)
                .await
                .map_err(io::Error::other)?;
            (Some((listener, app)), Some(verifier))
        }
        None => (None, None),
    };
    let blob_url = endpoint(&blob)?;
    let queue_url = queue.as_ref().map(endpoint).transpose()?;
    let table_url = table.as_ref().map(endpoint).transpose()?;
    let mut urls = vec![("blob", blob_url.clone())];
    if let Some(url) = &queue_url {
        urls.push(("queue", url.clone()));
    }
    if let Some(url) = &table_url {
        urls.push(("table", url.clone()));
    }
    for (key, scheme, listener) in [
        ("portal", "http", portal.as_ref()),
        ("serviceBus", "sb", bus.as_ref()),
        ("serviceBusAdmin", "http", bus_admin.as_ref()),
        ("appConfig", "https", config.as_ref()),
        ("vault", "https", vault.as_ref()),
        ("cosmos", "https", cosmos.as_ref()),
        ("eventGrid", "https", grid.as_ref()),
        (
            "identity",
            "https",
            identity.as_ref().map(|(listener, _)| listener),
        ),
    ] {
        if let Some(listener) = listener {
            urls.push((key, format!("{scheme}://{}", advertised(listener)?)));
        }
    }
    let portal_app = if let (Some(listener), Some(queue_url), Some(table_url)) =
        (&portal, queue_url, table_url)
    {
        let address = advertised(listener)?;
        let host = if address.port() == 80 {
            address.ip().to_string()
        } else {
            address.to_string()
        };
        let cosmos_host = cosmos
            .as_ref()
            .map(|s| s.local_addr().map(|a| a.to_string()))
            .transpose()?;
        let portal_bus = match (&bus, &broker) {
            (Some(listener), Some(broker)) => {
                Some((format!("sb://{}", listener.local_addr()?), broker.clone()))
            }
            _ => None,
        };
        portal::router(
            db.clone(),
            host,
            (blob_url, queue_url, table_url),
            cosmos_host,
            portal_bus,
            urls.iter()
                .find(|(name, _)| *name == "eventGrid")
                .map(|(_, url)| (url.clone(), published.clone())),
        )
    } else {
        Router::new()
    };
    // Check cancellation after SQLite startup and before spawning or announcing anything.
    if let Some(result) = stop.as_mut().now_or_never() {
        result?;
        return Ok(cancellation);
    }
    let serving = async {
        tokio::try_join!(
            service_bus::serve(bus, bus_admin, broker),
            serve_https(config, tls.clone(), db.clone(), |db, host| {
                app_config::router(db, host, verifier.clone())
            }),
            serve_https(vault, tls.clone(), db.clone(), |db, host| vault_router(
                db,
                host,
                verifier.clone()
            )),
            event_grid::deliver(hooks, db.clone(), changes),
            serve_https(
                grid,
                tls.clone(),
                db.clone(),
                |db, host| event_grid::router(db, host, published)
            ),
            serve_https(cosmos, tls.clone(), db.clone(), cosmos::router),
            async move {
                if let (Some((listener, app)), Some(tls)) = (identity, tls) {
                    config_tls::serve(listener, tls, app).await?;
                }
                Ok(())
            },
            serve(
                Some(blob),
                testing::fail_first(
                    Router::new().fallback(blob::handle).with_state(db.clone()),
                    start.fail_blob
                )
            ),
            serve(
                queue,
                testing::fail_first(
                    Router::new().fallback(queue::handle).with_state(db.clone()),
                    start.fail_queue
                )
            ),
            serve(
                table,
                testing::fail_first(
                    Router::new().fallback(table::handle).with_state(db),
                    start.fail_table
                )
            ),
            serve(portal, portal_app),
        )?;
        Ok::<_, io::Error>(())
    };
    let endpoints = || {
        let map: std::collections::BTreeMap<_, _> =
            urls.iter().map(|(key, url)| (key, url)).collect();
        serde_json::to_string(&map)
    };
    if !start.run.is_empty() {
        return testing::run(&start.run, endpoints()?, serving, stop).await;
    }
    match start.output {
        Output::Text => {
            for (_, url) in urls {
                println!("{url}");
            }
        }
        Output::Json => println!("{}", endpoints()?),
    }
    tokio::select! {
        biased;
        result = stop => result?,
        result = serving => result?,
    }
    Ok(ExitCode::SUCCESS)
}

async fn serve_https(
    listener: Option<TcpListener>,
    tls: Option<tokio_rustls::TlsAcceptor>,
    db: sqlx::SqlitePool,
    router: impl FnOnce(sqlx::SqlitePool, String) -> Router,
) -> io::Result<()> {
    if let (Some(listener), Some(tls)) = (listener, tls) {
        let host = listener.local_addr()?.to_string();
        config_tls::serve(listener, tls, router(db, host)).await?;
    }
    Ok(())
}

fn vault_router(
    db: sqlx::SqlitePool,
    host: String,
    verifier: Option<Arc<identity::Verifier>>,
) -> Router {
    use axum::{http::header, response::IntoResponse};
    Router::new().fallback(move |req: axum::extract::Request| async move {
        let (parts, mut body) = req.into_parts();
        if let Some(verifier) = &verifier {
            if config_tls::unique(&parts.headers, "host") != Some(host.as_str()) {
                return axum::http::StatusCode::BAD_REQUEST.into_response();
            }
            let Some(role) = identity::bearer(&parts.headers)
                .and_then(|token| verifier.verify(token, &[identity::VAULT]).ok())
            else {
                return config_tls::vault_unauthorized(verifier.authority());
            };
            if !role.allows(&parts.method) {
                return secrets::forbidden();
            }
        } else if let Some(response) = config_tls::vault_challenge(&parts.headers, &host) {
            return response;
        }
        // Leave room for JSON escaping and metadata; the handler limits decoded values.
        match storage::read_body(&mut body, 256 * 1024).await {
            Ok(bytes) => secrets::handle(&db, &host, &parts, &bytes).await,
            Err(err) => (err.0, [(header::CONNECTION, "close")]).into_response(),
        }
    })
}

async fn open_storage(dir: &std::path::Path, queue: bool, table: bool) -> Result<sqlx::SqlitePool> {
    std::fs::create_dir_all(dir)?;
    let db = store::open(&dir.join("blob.sqlite")).await?;
    if queue {
        queue::init(&db).await?;
    }
    if table {
        table::init(&db).await?;
    }
    Ok(db)
}

// Published host ports mirror container ports. Never advertise a wildcard address.
fn advertised(listener: &TcpListener) -> io::Result<std::net::SocketAddr> {
    Ok((Ipv4Addr::LOCALHOST, listener.local_addr()?.port()).into())
}

fn endpoint(listener: &TcpListener) -> io::Result<String> {
    Ok(format!(
        "http://{}/{}",
        advertised(listener)?,
        auth::ACCOUNT
    ))
}

async fn bind(ip: Ipv4Addr, port: Option<u16>) -> io::Result<Option<TcpListener>> {
    match port {
        Some(port) => Ok(Some(TcpListener::bind((ip, port)).await?)),
        None => Ok(None),
    }
}

async fn serve(listener: Option<TcpListener>, app: Router) -> io::Result<()> {
    if let Some(listener) = listener {
        axum::serve(listener, app).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;

#[test]
fn https_ports_require_a_shared_certificate_pair() {
    let valid = |flags: &[&str]| {
        Cli::try_parse_from(["azemu", "start"].into_iter().chain(flags.iter().copied())).is_ok()
    };
    assert!(valid(&[]));
    for port in ["--app-config-port", "--vault-port", "--cosmos-port"] {
        assert!(valid(&[
            port,
            "0",
            "--tls-cert",
            "cert",
            "--tls-key",
            "key"
        ]));
        assert!(!valid(&[port, "0"]));
        assert!(!valid(&[port, "0", "--tls-cert", "cert"]));
        assert!(!valid(&[port, "0", "--tls-key", "key"]));
    }
    assert!(valid(&[
        "--app-config-port",
        "0",
        "--vault-port",
        "0",
        "--tls-cert",
        "cert",
        "--tls-key",
        "key"
    ]));
    assert!(!valid(&["--tls-cert", "cert"]));
    assert!(!valid(&["--tls-key", "key"]));
    assert!(!valid(&["--tls-cert", "cert", "--tls-key", "key"]));
}

#[test]
fn docker_binding_is_opt_in() {
    for (args, expected) in [
        (vec!["azemu", "start"], Ipv4Addr::LOCALHOST),
        (vec!["azemu", "start", "--docker"], Ipv4Addr::UNSPECIFIED),
    ] {
        let Command::Start(start) = Cli::try_parse_from(args).unwrap().command else {
            panic!("expected start");
        };
        assert_eq!(start.storage_ip(), expected);
    }
}
