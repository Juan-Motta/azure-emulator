//! Validate the whole local ARM subset before opening the data directory.
use crate::{auth::ACCOUNT, blob, open_storage, queue, storage::valid_name, store, table};
mod bicep;
mod expressions;
mod fixtures;
pub use fixtures::Fixtures;
mod json;

use json::{Object, Unique};
use serde::Deserialize;
use sqlx::{ConnectOptions, Connection, SqlitePool, sqlite::SqliteConnectOptions};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap, HashMap},
    path::Path,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// An omitted ARM field can default; an explicit null is not a supported value.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    input: D,
) -> std::result::Result<Option<T>, D::Error> {
    match Option::<T>::deserialize(input)? {
        Some(value) => Ok(Some(value)),
        None => Err(serde::de::Error::custom("unexpected null")),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Template {
    #[serde(rename = "$schema")]
    #[serde(default, deserialize_with = "present")]
    schema: Option<String>,
    #[serde(rename = "contentVersion")]
    #[serde(default, deserialize_with = "present")]
    _version: Option<String>,
    #[serde(default, deserialize_with = "present")]
    parameters: Option<Unique<Object<Parameter>>>,
    #[serde(default)]
    variables: Unique<String>,
    #[serde(default, deserialize_with = "present", rename = "metadata")]
    _metadata: Option<Object<Metadata>>,
    resources: Vec<Object<Resource>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    _generator: Unique<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Parameter {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "defaultValue")]
    #[serde(default, deserialize_with = "present")]
    default: Option<String>,
    #[serde(default, deserialize_with = "present", rename = "metadata")]
    _metadata: Option<Object<ParameterMetadata>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParameterMetadata {
    #[serde(rename = "description")]
    _description: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParameterFile {
    #[serde(rename = "$schema")]
    #[serde(default, deserialize_with = "present")]
    schema: Option<String>,
    #[serde(rename = "contentVersion")]
    #[serde(default, deserialize_with = "present")]
    _version: Option<String>,
    parameters: Unique<Object<Override>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Override {
    value: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Resource {
    #[serde(rename = "type")]
    ty: String,
    api_version: String,
    name: String,
    #[serde(default, deserialize_with = "present")]
    location: Option<String>,
    #[serde(default, deserialize_with = "present")]
    kind: Option<String>,
    #[serde(default, deserialize_with = "present")]
    sku: Option<Unique<String>>,
    #[serde(default, deserialize_with = "present")]
    properties: Option<Unique<String>>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    resources: Vec<Object<Resource>>,
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(path, &bytes)
}

fn parse<T: serde::de::DeserializeOwned>(path: &Path, bytes: &[u8]) -> Result<T> {
    serde_json::from_slice::<Object<T>>(bytes)
        .map(|Object(value)| value)
        .map_err(|e| format!("{}: {e}", path.display()).into())
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Container,
    Queue,
    Table,
}

#[derive(Default)]
pub struct Plan(Vec<(Kind, String)>);

#[derive(Default)]
struct Builder {
    parameters: BTreeMap<String, String>,
    variables: BTreeMap<String, String>,
    ids: HashMap<String, usize>,
    nodes: Vec<Node>,
}

struct Node {
    target: Option<(Kind, String)>,
    dependencies: Vec<String>,
}

impl Plan {
    pub async fn load(
        path: &Path,
        parameters: Option<&Path>,
        cancel: Option<crate::Shutdown<'_>>,
    ) -> Result<Option<Self>> {
        let template: Template = if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("bicep"))
        {
            let Some(bytes) = bicep::compile(path, cancel).await? else {
                return Ok(None);
            };
            parse(path, &bytes)?
        } else {
            read(path)?
        };
        if template.schema.as_deref().is_some_and(|s| {
            s != "https://schema.management.azure.com/schemas/2019-04-01/deploymentTemplate.json#"
        }) {
            return Err("unsupported ARM template schema".into());
        }
        let mut overrides = BTreeMap::new();
        if let Some(path) = parameters {
            let file: ParameterFile = read(path)?;
            if file.schema.as_deref().is_some_and(|s| s != "https://schema.management.azure.com/schemas/2019-04-01/deploymentParameters.json#") {
                return Err("unsupported ARM parameters schema".into());
            }
            overrides = file.parameters.0;
        }
        let mut plan = Builder {
            variables: template.variables.0,
            ..Builder::default()
        };
        for (key, Object(param)) in template.parameters.map(|p| p.0).unwrap_or_default() {
            if !param.kind.eq_ignore_ascii_case("string") {
                return Err(format!("unsupported parameter type for {key}: {}", param.kind).into());
            }
            if param.default.as_deref().is_some_and(|s| s.starts_with('[')) {
                return Err(format!("unsupported default expression for {key}").into());
            }
            let value = overrides
                .remove(&key)
                .map(|Object(v)| v.value)
                .or(param.default)
                .ok_or_else(|| format!("missing parameter: {key}"))?;
            plan.parameters.insert(key, value);
        }
        if let Some(key) = overrides.keys().next() {
            return Err(format!("unknown parameter: {key}").into());
        }
        for value in plan.variables.values() {
            expressions::resolve(value, &plan.parameters, &plan.variables)?;
        }
        for Object(resource) in template.resources {
            plan.add(resource, "", "")?;
        }
        Ok(Some(Self(plan.ordered()?)))
    }
}

impl Builder {
    fn ordered(mut self) -> Result<Vec<(Kind, String)>> {
        // Prefer declaration order when more than one resource is ready.
        let mut ready = BinaryHeap::new();
        let mut followers = vec![vec![]; self.nodes.len()];
        let mut pending = Vec::new();
        for (i, node) in self.nodes.iter().enumerate() {
            pending.push(node.dependencies.len());
            if node.dependencies.is_empty() {
                ready.push(Reverse(i));
            }
            for dep in &node.dependencies {
                let &parent = self
                    .ids
                    .get(dep)
                    .ok_or_else(|| format!("missing dependency: {dep}"))?;
                followers[parent].push(i);
            }
        }
        let mut creates = Vec::new();
        while let Some(Reverse(i)) = ready.pop() {
            if let Some(target) = self.nodes[i].target.take() {
                creates.push(target);
            }
            for &child in &followers[i] {
                pending[child] -= 1;
                if pending[child] == 0 {
                    ready.push(Reverse(child));
                }
            }
        }
        if pending.iter().any(|&n| n != 0) {
            return Err("dependency cycle".into());
        }
        Ok(creates)
    }

    fn add(&mut self, resource: Resource, parent_type: &str, parent_name: &str) -> Result<()> {
        let ty = format!("{parent_type}{}", resource.ty);
        let name = format!(
            "{parent_name}{}",
            expressions::resolve(&resource.name, &self.parameters, &self.variables)?
        );
        if resource.api_version != "2023-05-01" {
            return Err(format!("unsupported apiVersion {} for {ty}", resource.api_version).into());
        }
        let parts: Vec<_> = name.split('/').collect();
        let account = "Microsoft.Storage/storageAccounts";
        let suffix = ty
            .strip_prefix(account)
            .ok_or_else(|| format!("unsupported resource type: {ty}"))?;
        if parts[0] != ACCOUNT {
            return Err(format!("only account {ACCOUNT} is supported: {name}").into());
        }
        let props = resource.properties.unwrap_or_default();
        if !props.0.is_empty()
            && !(suffix == "/blobServices/containers" && props.only("publicAccess", "None"))
        {
            return Err(format!("unsupported properties for {ty} {name}").into());
        }
        if suffix.is_empty() {
            if resource.kind.as_deref().is_some_and(|k| k != "StorageV2")
                || resource
                    .sku
                    .is_some_and(|s| !s.only("name", "Standard_LRS"))
            {
                return Err(format!("unsupported kind or sku for {name}").into());
            }
            if let Some(location) = resource.location {
                expressions::resolve(&location, &self.parameters, &self.variables)?;
            }
        } else if resource.kind.is_some() || resource.sku.is_some() || resource.location.is_some() {
            return Err(format!("unsupported account fields on {ty}").into());
        }
        let target = match (suffix, parts.as_slice()) {
            ("", [_]) | ("/blobServices" | "/queueServices" | "/tableServices", [_, "default"]) => {
                None
            }
            ("/blobServices/containers", [_, "default", n]) if valid_name(n) => {
                Some((Kind::Container, *n))
            }
            ("/queueServices/queues", [_, "default", n]) if valid_name(n) => {
                Some((Kind::Queue, *n))
            }
            ("/tableServices/tables", [_, "default", n]) if table::valid_table(n).is_ok() => {
                Some((Kind::Table, *n))
            }
            _ => {
                return Err(
                    format!("unsupported resource type or invalid name: {ty} {name}").into(),
                );
            }
        };
        let id = format!("{ty}:{name}").to_ascii_lowercase();
        if self.ids.insert(id, self.nodes.len()).is_some() {
            return Err(format!("duplicate resource: {ty} {name}").into());
        }
        let mut dependencies = Vec::new();
        if !parent_type.is_empty() {
            dependencies.push(
                format!(
                    "{}:{}",
                    parent_type.trim_end_matches('/'),
                    parent_name.trim_end_matches('/')
                )
                .to_ascii_lowercase(),
            );
        }
        for dep in resource.depends_on {
            let id = expressions::dependency(&dep, &self.parameters, &self.variables)?;
            dependencies.push(id.to_ascii_lowercase());
        }
        self.nodes.push(Node {
            target: target.map(|(kind, leaf)| (kind, leaf.to_owned())),
            dependencies,
        });
        for Object(child) in resource.resources {
            self.add(child, &format!("{ty}/"), &format!("{name}/"))?;
        }
        Ok(())
    }
}

impl Plan {
    pub async fn preview(&self, dir: &Path) -> Result<Vec<bool>> {
        let mut missing = vec![true; self.0.len()];
        let file = dir.join("blob.sqlite");
        if !file.try_exists()? {
            return Ok(missing);
        }
        let mut db = SqliteConnectOptions::new()
            .filename(file)
            .read_only(true)
            .connect()
            .await?;
        let mut tx = db.begin().await?;
        // Earlier databases may not have initialized Queue or Table yet.
        let tables: Vec<String> =
            sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type='table'")
                .fetch_all(&mut *tx)
                .await?;
        for ((kind, name), absent) in self.0.iter().zip(&mut missing) {
            let (table, query) = match kind {
                Kind::Container => ("containers", "SELECT 1 FROM containers WHERE name=?"),
                Kind::Queue => ("queues", "SELECT 1 FROM queues WHERE name=?"),
                Kind::Table => ("table_names", "SELECT 1 FROM table_names WHERE name=?"),
            };
            if tables.iter().any(|t| t == table) {
                *absent = sqlx::query_scalar::<_, i64>(query)
                    .bind(name)
                    .fetch_optional(&mut *tx)
                    .await?
                    .is_none();
            }
        }
        Ok(missing)
    }

    pub async fn apply(
        &self,
        dir: &Path,
        queue: bool,
        table: bool,
    ) -> Result<(SqlitePool, Vec<bool>)> {
        let creates = &self.0;
        let db = open_storage(
            dir,
            queue || creates.iter().any(|(kind, _)| matches!(kind, Kind::Queue)),
            table || creates.iter().any(|(kind, _)| matches!(kind, Kind::Table)),
        )
        .await?;
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
        let mut created = Vec::with_capacity(creates.len());
        for (kind, name) in creates {
            let added = match kind {
                Kind::Container => {
                    let (date, tag) = blob::new_version();
                    store::create(&mut *tx, name, &date, &tag).await?
                }
                Kind::Queue => queue::create(&mut *tx, name).await?,
                Kind::Table => table::create(&mut *tx, name).await?,
            };
            created.push(added);
        }
        tx.commit().await?;
        Ok((db, created))
    }

    pub fn report(&self, changes: &[bool], preview: bool) {
        let (action, summary) = if preview {
            ("would create", "to create")
        } else {
            ("created", "created")
        };
        let mut report = String::new();
        let mut count = 0;
        for ((kind, name), &changed) in self.0.iter().zip(changes) {
            count += usize::from(changed);
            let state = if changed { action } else { "existing" };
            report.push_str(&format!("{state} {kind:?} {name}\n"));
        }
        println!(
            "{report}{count} {summary}, {} existing",
            changes.len() - count
        );
    }
}
