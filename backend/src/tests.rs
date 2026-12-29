use crate::{blob, store};
use axum::{
    body::{Body, to_bytes},
    extract::{Request, State},
    http::StatusCode,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::{path::Path, time::SystemTime};

fn create_at(date: SystemTime) -> Request {
    let date = httpdate::fmt_http_date(date);
    let key=STANDARD.decode("Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==").unwrap();
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).unwrap();
    let message = format!(
        "PUT{}x-ms-date:{date}\n/devstoreaccount1/devstoreaccount1/docs\nrestype:container",
        "\n".repeat(12)
    );
    mac.update(message.as_bytes());
    let signature = STANDARD.encode(mac.finalize().into_bytes());
    Request::put("/devstoreaccount1/docs?restype=container")
        .header("x-ms-date", date)
        .header("content-length", "0")
        .header(
            "authorization",
            format!("SharedKey devstoreaccount1:{signature}"),
        )
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn stale_or_modified_requests_cannot_create_containers() {
    let db = store::open(Path::new(":memory:")).await.unwrap();
    let mut changed = create_at(SystemTime::now());
    *changed.uri_mut() = "/devstoreaccount1/other?restype=container".parse().unwrap();
    for request in [
        changed,
        create_at(SystemTime::UNIX_EPOCH),
        Request::default(),
    ] {
        let response = blob::handle(State(db.clone()), request).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            response.headers()["x-ms-error-code"],
            "AuthenticationFailed"
        );
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("<Code>AuthenticationFailed</Code>"));
    }
    assert!(store::list(&db, None, "", "", 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn signed_create_is_persisted_once() {
    let db = store::open(Path::new(":memory:")).await.unwrap();
    for expected in [StatusCode::CREATED, StatusCode::CONFLICT] {
        let response = blob::handle(State(db.clone()), create_at(SystemTime::now())).await;
        assert_eq!(response.status(), expected);
        let rows = store::list(&db, None, "", "", 10).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "docs");
    }
}

#[tokio::test]
async fn storage_creates_share_one_transaction() -> sqlx::Result<()> {
    let db = store::open(Path::new(":memory:")).await?;
    crate::queue::init(&db).await?;
    crate::table::init(&db).await?;
    let mut tx = db.begin().await?;
    for expected in [true, false] {
        assert_eq!(
            store::create(&mut *tx, "docs", "date", "tag").await?,
            expected
        );
        assert_eq!(crate::queue::create(&mut *tx, "jobs").await?, expected);
        assert_eq!(crate::table::create(&mut *tx, "Orders").await?, expected);
    }
    tx.rollback().await?;
    assert!(store::create(&db, "docs", "date", "tag").await?);
    assert!(crate::queue::create(&db, "jobs").await?);
    assert!(crate::table::create(&db, "Orders").await?);
    Ok(())
}
