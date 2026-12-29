//! Account-only Cosmos Gateway fixture. The key is public test data.
#[allow(dead_code)]
#[path = "../src/config_tls.rs"]
mod config_tls;

#[path = "../src/cosmos/gateway.rs"]
mod gateway;

use axum::Router;
use std::{error::Error, net::Ipv4Addr, path::PathBuf};
use tokio::net::TcpListener;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let cert = PathBuf::from(args.next().ok_or("missing certificate")?);
    let key = PathBuf::from(args.next().ok_or("missing private key")?);
    let tls = config_tls::acceptor(&cert, &key)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let address = listener.local_addr()?;
    println!("{}", address.port());
    let app = Router::new()
        .fallback(gateway::account)
        .with_state(address.to_string());
    config_tls::serve(listener, tls, app).await?;
    Ok(())
}
