//! AMQP 1.0 framing and SASL negotiation. Queue access still requires CBS.
use super::{MAX_FRAME, Result};
use fe2o3_amqp_types::sasl::{SaslCode, SaslInit, SaslMechanisms, SaslOutcome};
use serde::Serialize;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

pub(super) async fn frame(
    s: &mut (impl tokio::io::AsyncRead + Unpin),
    kind: u8,
) -> Result<(u16, Vec<u8>)> {
    let n = s.read_u32().await?;
    if !(8..=MAX_FRAME).contains(&n) || s.read_u8().await? != 2 || s.read_u8().await? != kind {
        return Err("bad AMQP frame".into());
    }
    let channel = s.read_u16().await?;
    let mut data = vec![0; n as usize - 8];
    s.read_exact(&mut data).await?;
    Ok((channel, data))
}

pub(super) async fn write(
    s: &mut (impl tokio::io::AsyncWrite + Unpin),
    kind: u8,
    ch: u16,
    p: impl Serialize,
    body: &[u8],
) -> Result<()> {
    let mut buf = vec![0, 0, 0, 0, 2, kind];
    buf.extend(ch.to_be_bytes());
    buf.extend(serde_amqp::to_vec(&p)?);
    buf.extend(body);
    let size = buf.len() as u32;
    buf[..4].copy_from_slice(&size.to_be_bytes());
    tokio::time::timeout(std::time::Duration::from_secs(10), s.write_all(&buf)).await??;
    Ok(())
}

async fn header(s: &mut TcpStream, id: u8) -> Result<()> {
    let mut b = [0; 8];
    s.read_exact(&mut b).await?;
    if &b[..4] != b"AMQP" || b[4..] != [id, 1, 0, 0] {
        return Err("expected AMQP 1.0".into());
    }
    s.write_all(&b).await?;
    Ok(())
}

pub(super) async fn handshake(s: &mut TcpStream) -> Result<()> {
    header(s, 3).await?;
    write(
        s,
        1,
        0,
        SaslMechanisms {
            sasl_server_mechanisms: vec!["ANONYMOUS".into(), "MSSBCBS".into()].into(),
        },
        &[],
    )
    .await?;
    let init: SaslInit = serde_amqp::from_slice(&frame(s, 1).await?.1)?;
    if !matches!(init.mechanism.as_str(), "ANONYMOUS" | "MSSBCBS") {
        return Err("unsupported SASL mechanism".into());
    }
    write(
        s,
        1,
        0,
        SaslOutcome {
            code: SaslCode::Ok,
            additional_data: None,
        },
        &[],
    )
    .await?;
    header(s, 0).await
}
