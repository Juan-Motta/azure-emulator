use super::{Result, Unique};
use crate::{app_config, secrets};
use serde_json::{Value, json};
use std::{collections::HashSet, net::SocketAddr};

pub(super) async fn seed(
    tx: &mut sqlx::SqliteConnection,
    vault: Vec<Unique<Value>>,
    settings: Vec<Unique<Value>>,
    address: Option<SocketAddr>,
) -> Result<()> {
    let mut names = HashSet::new();
    for (i, item) in vault.into_iter().enumerate() {
        let mut fields = item.0;
        let Some(Value::String(name)) = fields.remove("name") else {
            return Err(format!("vault[{i}]: missing name").into());
        };
        if !secrets::valid(&name) {
            return Err(format!("vault[{i}]: invalid name").into());
        }
        if !names.insert(name.to_ascii_lowercase()) {
            return Err(format!("vault[{i}]: duplicate secret").into());
        }
        if fields
            .keys()
            .any(|k| !matches!(k.as_str(), "value" | "contentType" | "attributes" | "tags"))
            || fields
                .get("attributes")
                .and_then(Value::as_object)
                .is_some_and(|attrs| {
                    attrs
                        .keys()
                        .any(|k| !matches!(k.as_str(), "enabled" | "exp" | "nbf"))
                })
        {
            return Err(format!("vault[{i}]: unknown field").into());
        }
        secrets::seed(tx, &name, &Value::Object(fields.into_iter().collect()))
            .await
            .map_err(|status| format!("vault[{i}]: {status}"))?;
    }
    let mut keys = HashSet::new();
    for (i, item) in settings.into_iter().enumerate() {
        let mut fields = item.0;
        let Some(Value::String(key)) = fields.remove("key") else {
            return Err(format!("appConfig[{i}]: missing key").into());
        };
        let label = fields.remove("label").unwrap_or_default();
        let label = match &label {
            Value::Null => "",
            Value::String(s) if s == "\0" => "",
            Value::String(s) => s.as_str(),
            _ => return Err(format!("appConfig[{i}]: invalid label").into()),
        };
        if !keys.insert((key.to_owned(), label.to_owned())) {
            return Err(format!("appConfig[{i}]: duplicate key and label").into());
        }
        if let Some(secret) = fields.remove("secret") {
            let name = secret
                .as_str()
                .filter(|n| names.contains(&n.to_ascii_lowercase()))
                .ok_or_else(|| format!("appConfig[{i}]: unknown secret"))?;
            if fields.contains_key("value") || fields.contains_key("content_type") {
                return Err(
                    format!("appConfig[{i}]: secret replaces value and content_type").into(),
                );
            }
            let host = address.ok_or("missing vault endpoint")?;
            let reference = json!({"uri": format!("https://{host}/secrets/{name}")});
            fields.insert("value".into(), Value::String(reference.to_string()));
            fields.insert(
                "content_type".into(),
                json!("application/vnd.microsoft.appconfig.keyvaultref+json;charset=utf-8"),
            );
        }
        if !fields.contains_key("value")
            || fields
                .keys()
                .any(|k| !matches!(k.as_str(), "value" | "content_type" | "tags"))
        {
            return Err(format!("appConfig[{i}]: missing value or unknown field").into());
        }
        app_config::seed(tx, &key, label, fields.into_iter().collect())
            .await
            .map_err(|status| format!("appConfig[{i}]: {status}"))?;
    }
    Ok(())
}
