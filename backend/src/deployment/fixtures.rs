//! Seed a disposable database using service operations before publishing endpoints.
mod bus;
mod config;
mod limits;

use super::{Kind, Object, Plan, Result, Unique, valid_name};
use crate::{auth, blob, cosmos, queue, table};
use axum::{
    body::Body,
    extract::{Request, State},
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde_json::Value;
use sqlx::SqlitePool;
use std::net::SocketAddr;
use std::{collections::HashSet, fs::File, io::Read, path::Path};

const MAX_FILE: u64 = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fixtures {
    version: u8,
    #[serde(default, rename = "serviceBus", deserialize_with = "super::present")]
    service_bus: Option<Object<bus::Bus>>,
    #[serde(default)]
    blob: Unique<Unique<Object<Blob>>>,
    #[serde(default)]
    queue: Unique<Vec<String>>,
    #[serde(default)]
    table: Unique<Vec<Unique<Value>>>,
    #[serde(default, rename = "appConfig")]
    app_config: Vec<Unique<Value>>,
    #[serde(default)]
    vault: Vec<Unique<Value>>,
    #[serde(default)]
    cosmos: Unique<Unique<Object<Container>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Blob {
    content: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Container {
    partition_key: String,
    #[serde(default)]
    documents: Vec<Value>,
}

impl Fixtures {
    pub fn load(path: &Path, plan: &mut Plan) -> Result<Self> {
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|f| f.take(MAX_FILE + 1).read_to_end(&mut bytes))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if bytes.len() as u64 > MAX_FILE {
            return Err(format!("{}: fixtures exceed 16 MiB", path.display()).into());
        }
        let records = limits::check(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        // Serde diagnostics can quote input, including secret values.
        let Object(data) = serde_json::from_slice::<Object<Self>>(&bytes).map_err(|e| {
            format!(
                "{}: invalid fixture structure at line {}, column {}",
                path.display(),
                e.line(),
                e.column()
            )
        })?;
        drop(bytes);
        if data.version != 1 {
            return Err(format!("{}: expected fixture version 1", path.display()).into());
        }
        if let Some(Object(bus)) = &data.service_bus {
            bus.validate(records)
                .map_err(|e| format!("{}: serviceBus: {e}", path.display()))?;
        }
        let mut tables = HashSet::new();
        for (kind, name) in data
            .blob
            .0
            .keys()
            .map(|k| (Kind::Container, k))
            .chain(data.queue.0.keys().map(|k| (Kind::Queue, k)))
            .chain(data.table.0.keys().map(|k| (Kind::Table, k)))
        {
            let valid = match kind {
                Kind::Container | Kind::Queue => valid_name(name),
                Kind::Table => {
                    table::valid_table(name).is_ok() && tables.insert(name.to_ascii_lowercase())
                }
            };
            if !valid {
                return Err(
                    format!("{}: invalid or duplicate {kind:?} name", path.display()).into(),
                );
            }
            plan.0.push((kind, name.clone()));
        }
        for blobs in data.blob.0.values() {
            for (name, Object(blob)) in &blobs.0 {
                if !blob::valid_blob_name(name) {
                    return Err(format!("{}: invalid blob name", path.display()).into());
                }
                if blob.content.len() > blob::MAX_BYTES {
                    return Err(format!("{}: blob: RequestBodyTooLarge", path.display()).into());
                }
            }
        }
        for messages in data.queue.0.values() {
            for (i, text) in messages.iter().enumerate() {
                let reason = if text.len() > queue::MAX_MESSAGE_BYTES {
                    "MessageTooLarge"
                } else if text.contains(invalid_xml_char) {
                    "InvalidXmlDocument"
                } else {
                    continue;
                };
                return Err(format!("{}: queue message[{i}]: {reason}", path.display()).into());
            }
        }
        Ok(data)
    }

    pub fn has_service_bus(&self) -> bool {
        self.service_bus
            .as_ref()
            .is_some_and(|Object(bus)| !bus.is_empty())
    }

    pub fn has_queues(&self) -> bool {
        !self.queue.0.is_empty()
    }

    pub fn has_tables(&self) -> bool {
        !self.table.0.is_empty()
    }

    pub fn has_app_config(&self) -> bool {
        !self.app_config.is_empty()
    }

    pub fn has_cosmos(&self) -> bool {
        !self.cosmos.0.is_empty()
    }

    pub fn has_vault(&self) -> bool {
        !self.vault.is_empty()
    }

    pub async fn apply(
        self,
        db: &SqlitePool,
        vault: Option<SocketAddr>,
        broker: Option<&crate::service_bus::Broker>,
    ) -> Result<()> {
        if let Some(Object(bus)) = self.service_bus
            && !bus.is_empty()
        {
            bus.apply(broker.ok_or("missing Service Bus broker")?)
                .await?;
        }
        let mut tables = Vec::new();
        for (name, rows) in self.table.0 {
            let mut documents = Vec::with_capacity(rows.len());
            for (i, row) in rows.into_iter().enumerate() {
                documents.push(
                    table::fixture(row.0.into_iter().collect())
                        .map_err(|e| format!("table row[{i}]: {}", e.1))?,
                );
            }
            tables.push((name, documents));
        }
        for (container, blobs) in self.blob.0 {
            for (name, Object(blob)) in blobs.0 {
                let path = format!(
                    "{container}/{}",
                    utf8_percent_encode(&name, NON_ALPHANUMERIC)
                );
                write_blob(db, &path, blob.content)
                    .await
                    .map_err(|e| format!("blob: {e}"))?;
            }
        }
        if !self.queue.0.is_empty()
            || !tables.is_empty()
            || !self.app_config.is_empty()
            || !self.vault.is_empty()
            || !self.cosmos.0.is_empty()
        {
            let mut tx = db.begin().await?;
            config::seed(&mut tx, self.vault, self.app_config, vault).await?;
            for (name, messages) in self.queue.0 {
                queue::seed(&mut tx, &name, messages)
                    .await
                    .map_err(|e| format!("queue: {}", e.1))?;
            }
            for (name, rows) in tables {
                table::seed(&mut tx, &name, rows)
                    .await
                    .map_err(|e| format!("table: {}", e.1))?;
            }
            for (db_index, (name, containers)) in self.cosmos.0.into_iter().enumerate() {
                let database = cosmos::seed_database(&mut tx, &name)
                    .await
                    .map_err(|e| format!("cosmos database[{db_index}]: {e}"))?;
                for (index, (id, Object(spec))) in containers.0.into_iter().enumerate() {
                    let parent =
                        cosmos::seed_container(&mut tx, &database, &id, &spec.partition_key)
                            .await
                            .map_err(|e| {
                                format!("cosmos database[{db_index}]/container[{index}]: {e}")
                            })?;
                    for (i, value) in spec.documents.into_iter().enumerate() {
                        cosmos::seed_document(&mut tx, &name, &parent, value)
                            .await
                            .map_err(|e| format!("cosmos database[{db_index}]/container[{index}]/documents[{i}]: {e}"))?;
                    }
                }
            }
            tx.commit().await?;
        }
        Ok(())
    }
}

// Direct queue inserts must still produce text that XML clients can read.
fn invalid_xml_char(c: char) -> bool {
    matches!(c, '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}')
}

async fn write_blob(db: &SqlitePool, path: &str, body: String) -> Result<()> {
    let uri = format!("/{}/{path}", auth::ACCOUNT);
    let (mut parts, body) = Request::put(uri)
        .header("x-ms-blob-type", "BlockBlob")
        .header("content-length", body.len())
        .body(Body::from(body))?
        .into_parts();
    auth::sign_storage(&mut parts).ok_or("cannot sign fixture request")?;
    let response = blob::handle(State(db.clone()), Request::from_parts(parts, body)).await;
    if !response.status().is_success() {
        let code = response
            .headers()
            .get("x-ms-error-code")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("Storage error");
        return Err(format!("{code} ({})", response.status()).into());
    }
    Ok(())
}
