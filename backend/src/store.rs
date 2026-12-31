use sqlx::{Row, sqlite::SqliteRow};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use std::path::Path;

pub(crate) fn options(file: &Path) -> SqliteConnectOptions {
    SqliteConnectOptions::new()
        .filename(file)
        .create_if_missing(true)
        .foreign_keys(true)
}

pub async fn open(file: &Path) -> sqlx::Result<SqlitePool> {
    let options = options(file);
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    // Reserve the writer before inspecting a schema that may need migration.
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::raw_sql(
        "
        CREATE TABLE IF NOT EXISTS containers (
            name TEXT PRIMARY KEY, modified TEXT NOT NULL, etag TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS blobs (
            container TEXT NOT NULL REFERENCES containers(name) ON DELETE CASCADE,
            name TEXT NOT NULL, modified TEXT NOT NULL, etag TEXT NOT NULL,
            mime TEXT NOT NULL, encoding TEXT, language TEXT, disposition TEXT,
            cache_control TEXT, md5 TEXT, data BLOB NOT NULL, PRIMARY KEY(container, name)
        );
    ",
    )
    .execute(&mut *tx)
    .await?;
    // The original v0.1 schema stored only MIME. Preserve bytes and ETags on upgrade.
    let legacy: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM pragma_table_info('blobs') WHERE name='md5')",
    )
    .fetch_one(&mut *tx)
    .await?;
    if legacy {
        sqlx::raw_sql(
            "
            ALTER TABLE blobs ADD COLUMN encoding TEXT;
            ALTER TABLE blobs ADD COLUMN language TEXT;
            ALTER TABLE blobs ADD COLUMN disposition TEXT;
            ALTER TABLE blobs ADD COLUMN cache_control TEXT;
            ALTER TABLE blobs ADD COLUMN md5 TEXT;
        ",
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(db)
}

pub async fn create<'a>(
    db: impl sqlx::SqliteExecutor<'a>,
    container: &str,
    modified: &str,
    tag: &str,
) -> sqlx::Result<bool> {
    let result = sqlx::query("INSERT INTO containers VALUES (?,?,?) ON CONFLICT(name) DO NOTHING")
        .bind(container)
        .bind(modified)
        .bind(tag)
        .execute(db)
        .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn container_info(
    db: &SqlitePool,
    container: &str,
) -> sqlx::Result<Option<(String, String)>> {
    sqlx::query_as("SELECT modified,etag FROM containers WHERE name=?")
        .bind(container)
        .fetch_optional(db)
        .await
}

#[derive(Default)]
pub struct ContentProperties {
    pub mime: String,
    pub encoding: Option<String>,
    pub language: Option<String>,
    pub disposition: Option<String>,
    pub cache_control: Option<String>,
    pub md5: Option<String>,
}

impl ContentProperties {
    fn from_row(row: &SqliteRow) -> sqlx::Result<Self> {
        Ok(Self {
            mime: row.try_get("mime")?,
            encoding: row.try_get("encoding")?,
            language: row.try_get("language")?,
            disposition: row.try_get("disposition")?,
            cache_control: row.try_get("cache_control")?,
            md5: row.try_get("md5")?,
        })
    }
}

pub struct Upload<'a> {
    pub modified: &'a str,
    pub tag: &'a str,
    pub properties: &'a ContentProperties,
    pub data: &'a [u8],
    pub overwrite: bool,
}

pub enum Put {
    Stored,
    MissingContainer,
    AlreadyExists,
}

pub async fn put(
    db: &SqlitePool,
    container: &str,
    generation: &str,
    name: &str,
    upload: Upload<'_>,
) -> sqlx::Result<Put> {
    if insert_blob(db, container, generation, name, &upload).await? {
        return Ok(Put::Stored);
    }
    if !upload.overwrite
        && container_info(db, container)
            .await?
            .is_some_and(|(_, tag)| tag == generation)
    {
        return Ok(Put::AlreadyExists);
    }
    Ok(Put::MissingContainer)
}

pub(crate) async fn insert_blob<'a>(
    db: impl sqlx::SqliteExecutor<'a>,
    container: &str,
    generation: &str,
    name: &str,
    upload: &Upload<'_>,
) -> sqlx::Result<bool> {
    // Container ETags never change within a generation. Check inside the write,
    // after receiving the body, so an old upload cannot target a replacement.
    let result = sqlx::query(
        "INSERT INTO blobs (container,name,modified,etag,mime,encoding,language,disposition,cache_control,md5,data)
        SELECT name,?,?,?,?,?,?,?,?,?,? FROM containers WHERE name=? AND etag=?
        ON CONFLICT(container,name) DO UPDATE SET modified=excluded.modified, etag=excluded.etag,
        mime=excluded.mime, encoding=excluded.encoding, language=excluded.language,
        disposition=excluded.disposition, cache_control=excluded.cache_control,
        md5=excluded.md5, data=excluded.data WHERE ?",
    )
    .bind(name)
    .bind(upload.modified)
    .bind(upload.tag)
    .bind(&upload.properties.mime)
    .bind(&upload.properties.encoding)
    .bind(&upload.properties.language)
    .bind(&upload.properties.disposition)
    .bind(&upload.properties.cache_control)
    .bind(&upload.properties.md5)
    .bind(upload.data)
    .bind(container)
    .bind(generation)
    .bind(upload.overwrite)
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

#[derive(Clone, Copy)]
pub enum Read {
    Properties,
    Full,
    Range { start: i64, count: i64 },
}

pub struct Blob {
    pub modified: String,
    pub tag: String,
    pub properties: ContentProperties,
    pub size: i64,
    pub data: Vec<u8>,
}

pub async fn get(
    db: &SqlitePool,
    container: &str,
    name: &str,
    read: Read,
) -> sqlx::Result<Option<Blob>> {
    // Project metadata and payload in one SQLite snapshot. substr uses one-based byte offsets.
    let query = match read {
        Read::Properties => sqlx::query(
            "SELECT modified,etag,mime,encoding,language,disposition,cache_control,md5,length(data) AS size,X'' AS payload
            FROM blobs WHERE container=? AND name=?",
        ),
        Read::Full => sqlx::query(
            "SELECT modified,etag,mime,encoding,language,disposition,cache_control,md5,length(data) AS size,data AS payload
            FROM blobs WHERE container=? AND name=?",
        ),
        Read::Range { start, count } => sqlx::query(
            "SELECT modified,etag,mime,encoding,language,disposition,cache_control,md5,length(data) AS size,
            substr(data,?,?) AS payload FROM blobs WHERE container=? AND name=?",
        )
        .bind(start + 1)
        .bind(count),
    };
    query
        .bind(container)
        .bind(name)
        .try_map(|row| {
            Ok(Blob {
                modified: row.try_get("modified")?,
                tag: row.try_get("etag")?,
                properties: ContentProperties::from_row(&row)?,
                size: row.try_get("size")?,
                data: row.try_get("payload")?,
            })
        })
        .fetch_optional(db)
        .await
}

pub async fn remove(db: &SqlitePool, container: &str, blob: Option<&str>) -> sqlx::Result<bool> {
    let query = match blob {
        Some(name) => sqlx::query("DELETE FROM blobs WHERE container=? AND name=?")
            .bind(container)
            .bind(name),
        None => sqlx::query("DELETE FROM containers WHERE name=?").bind(container),
    };
    Ok(query.execute(db).await?.rows_affected() == 1)
}

pub async fn remove_version(
    db: &SqlitePool,
    container: &str,
    name: &str,
    etag: &str,
) -> sqlx::Result<bool> {
    let result = sqlx::query("DELETE FROM blobs WHERE container=? AND name=? AND etag=?")
        .bind(container)
        .bind(name)
        .bind(etag)
        .execute(db)
        .await?;
    Ok(result.rows_affected() == 1)
}

pub struct Entry {
    pub name: String,
    pub modified: String,
    pub tag: String,
    pub size: i64,
    pub properties: Option<ContentProperties>,
}

pub async fn list(
    db: &SqlitePool,
    container: Option<&str>,
    prefix: &str,
    after: &str,
    limit: i64,
) -> sqlx::Result<Vec<Entry>> {
    let query = match container {
        Some(c) => sqlx::query(
            "SELECT name,modified,etag,length(data) AS size,mime,encoding,language,disposition,cache_control,md5 FROM blobs
            WHERE container=? AND instr(name,?)=1 AND name>? ORDER BY name LIMIT ?",
        )
        .bind(c),
        None => sqlx::query(
            "SELECT name,modified,etag,0 AS size FROM containers
            WHERE instr(name,?)=1 AND name>? ORDER BY name LIMIT ?",
        ),
    };
    query
        .bind(prefix)
        .bind(after)
        .bind(limit)
        .try_map(|row| {
            Ok(Entry {
                name: row.try_get("name")?,
                modified: row.try_get("modified")?,
                tag: row.try_get("etag")?,
                size: row.try_get("size")?,
                properties: container
                    .map(|_| ContentProperties::from_row(&row))
                    .transpose()?,
            })
        })
        .fetch_all(db)
        .await
}
