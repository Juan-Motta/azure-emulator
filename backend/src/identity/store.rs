use super::{Result, Roles};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use sqlx::{SqlitePool, sqlite::SqlitePoolOptions};
use std::{fs, path::Path};
use uuid::Uuid;

pub(super) async fn open(dir: &Path) -> Result<SqlitePool> {
    fs::create_dir_all(dir)?;
    let path = dir.join("identity.sqlite");
    // Create the key store privately before SQLite opens it, never chmod a symlink.
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    if let Err(error) = options.open(&path) {
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(error.into());
        }
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.is_file() {
            return Err("identity.sqlite must be a regular file, not a symlink".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o077 != 0 {
                return Err("identity.sqlite must be private to its owner (chmod 600)".into());
            }
        }
    }
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(crate::store::options(&path).create_if_missing(false))
        .await?;
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS signing_key (
            id INTEGER PRIMARY KEY CHECK (id=1), der BLOB NOT NULL
        );
        CREATE TABLE IF NOT EXISTS apps (
            id TEXT PRIMARY KEY NOT NULL, digest BLOB NOT NULL
        );",
    )
    .execute(&mut *tx)
    .await?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('apps') WHERE name='roles')",
    )
    .fetch_one(&mut *tx)
    .await?;
    if !exists {
        // Phase 3 applications already had full access to both services.
        sqlx::query(r#"ALTER TABLE apps ADD COLUMN roles TEXT NOT NULL DEFAULT '{"vault":"writer","app_config":"writer"}'"#)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(db)
}

pub(super) async fn signing_key(
    db: &SqlitePool,
    generate: fn() -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    // Serialize first use across processes. Only an absent row permits generation.
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let key = match sqlx::query_scalar("SELECT der FROM signing_key WHERE id=1")
        .fetch_optional(&mut *tx)
        .await?
    {
        Some(key) => key,
        None => {
            let key = generate()?;
            sqlx::query("INSERT INTO signing_key(id,der) VALUES(1,?)")
                .bind(&key)
                .execute(&mut *tx)
                .await?;
            key
        }
    };
    tx.commit().await?;
    Ok(key)
}

pub(super) async fn create_app(db: &SqlitePool, roles: Roles) -> Result<(String, String)> {
    let id = Uuid::new_v4().to_string();
    let mut random = [0; 32];
    aws_lc_rs::rand::fill(&mut random)?;
    let secret = URL_SAFE_NO_PAD.encode(random);
    sqlx::query("INSERT INTO apps(id,digest,roles) VALUES(?,?,?)")
        .bind(&id)
        .bind(Sha256::digest(secret.as_bytes()).to_vec())
        .bind(serde_json::to_string(&roles)?)
        .execute(db)
        .await?;
    Ok((id, secret))
}

pub(super) async fn set_roles(db: &SqlitePool, id: &str, roles: Roles) -> Result<()> {
    let result = sqlx::query("UPDATE apps SET roles=? WHERE id=?")
        .bind(serde_json::to_string(&roles)?)
        .bind(id)
        .execute(db)
        .await?;
    if result.rows_affected() == 0 {
        return Err("unknown local application".into());
    }
    Ok(())
}

pub(super) async fn authenticate(db: &SqlitePool, id: &str, secret: &str) -> Result<Option<Roles>> {
    let stored: Option<(Vec<u8>, String)> =
        sqlx::query_as("SELECT digest, roles FROM apps WHERE id=?")
            .bind(id)
            .fetch_optional(db)
            .await?;
    let Some((expected, roles)) = stored else {
        return Ok(None);
    };
    let digest = Sha256::digest(secret.as_bytes());
    if aws_lc_rs::constant_time::verify_slices_are_equal(&digest, &expected).is_err() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_str(&roles)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Role;

    #[tokio::test]
    async fn credentials_survive_restart_but_not_a_different_directory() -> Result<()> {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let db = open(&dir).await?;
        let (id, secret) = create_app(
            &db,
            Roles {
                vault: Role::Reader,
                app_config: Role::None,
            },
        )
        .await?;
        assert_eq!(URL_SAFE_NO_PAD.decode(&secret)?.len(), 32);
        assert!(Uuid::parse_str(&id).is_ok());
        let stored: Vec<u8> = sqlx::query_scalar("SELECT digest FROM apps")
            .fetch_one(&db)
            .await?;
        assert_eq!(stored, Sha256::digest(secret.as_bytes()).to_vec());
        db.close().await;

        let db = open(&dir).await?;
        let roles = authenticate(&db, &id, &secret).await?.unwrap();
        assert!(matches!(roles.vault, Role::Reader));
        assert!(matches!(roles.app_config, Role::None));
        assert!(authenticate(&db, &id, "wrong").await?.is_none());
        let other = open(&dir.join("other")).await?;
        assert!(authenticate(&other, &id, &secret).await?.is_none());
        db.close().await;
        other.close().await;
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_starts_share_one_key_and_never_replace_existing_bytes() -> Result<()> {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let (a, b) = tokio::try_join!(open(&dir), open(&dir))?;
        let (first, second) = tokio::try_join!(
            signing_key(&a, || Ok(vec![1])),
            signing_key(&b, || Ok(vec![2]))
        )?;
        assert_eq!(first, second);
        a.close().await;
        b.close().await;
        let db = open(&dir).await?;
        assert_eq!(
            signing_key(&db, || panic!("unexpected rotation")).await?,
            first
        );
        db.close().await;
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn creates_private_database_and_rejects_symlinks() -> Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        open(&dir).await?.close().await;
        let path = dir.join("identity.sqlite");
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        let other = dir.join("other");
        fs::create_dir(&other)?;
        symlink(path, other.join("identity.sqlite"))?;
        assert!(open(&other).await.is_err());
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
