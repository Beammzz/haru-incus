//! The hub's SQLite database.

use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::str::FromStr;

use anyhow::Context;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

const FILE_NAME: &str = "incus-ui.db";

/// Open (creating if needed) the database in `data_dir`, running migrations.
/// A missing `data_dir` is created with mode 0700.
pub async fn open(data_dir: &Path) -> anyhow::Result<SqlitePool> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(data_dir)
        .with_context(|| format!("creating {}", data_dir.display()))?;
    let options = SqliteConnectOptions::new()
        .filename(data_dir.join(FILE_NAME))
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
        .run(pool)
        .await
        .context("running migrations")
}
