//! The hub's SQLite database.

use std::fs::{OpenOptions, Permissions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::str::FromStr;

use anyhow::Context;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

pub const FILE_NAME: &str = "incus-ui.db";

/// Open (creating if needed) the database in `data_dir`, running migrations.
/// The directory is made mode 0700 and the database file 0600, whether or not
/// they existed: the file holds the password hash and the TOTP secret.
/// SQLite gives `-wal` and `-shm` the mode of the database file.
pub async fn open(data_dir: &Path) -> anyhow::Result<SqlitePool> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(data_dir)
        .with_context(|| format!("creating {}", data_dir.display()))?;
    std::fs::set_permissions(data_dir, Permissions::from_mode(0o700))
        .with_context(|| format!("restricting {}", data_dir.display()))?;
    let file = data_dir.join(FILE_NAME);
    // Create the file ourselves so it never exists with the umask's mode.
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&file)
        .with_context(|| format!("creating {}", file.display()))?;
    std::fs::set_permissions(&file, Permissions::from_mode(0o600))
        .with_context(|| format!("restricting {}", file.display()))?;
    let options = SqliteConnectOptions::new()
        .filename(&file)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .connect_with(options)
        .await
        .with_context(|| format!("opening database in {}", data_dir.display()))?;
    migrate(&pool).await?;
    Ok(pool)
}

/// A migrated, private in-memory database for tests.
pub async fn open_in_memory() -> anyhow::Result<SqlitePool> {
    // Every connection to `:memory:` is its own database, so keep exactly one alive.
    let options = SqliteConnectOptions::from_str("sqlite::memory:")?.foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .idle_timeout(None)
        .max_lifetime(None)
        .connect_with(options)
        .await?;
    migrate(&pool).await?;
    Ok(pool)
}

async fn migrate(pool: &SqlitePool) -> anyhow::Result<()> {
    sqlx::migrate!("./migrations")
        // Those of a later release, so that it can be rolled back to this one.
        .set_ignore_missing(true)
        .run(pool)
        .await
        .context("running migrations")
}
