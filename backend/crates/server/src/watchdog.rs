//! Keeps systemd's watchdog quiet while the hub can do its work.

use std::time::Duration;

use protocol::systemd;
use sqlx::SqlitePool;
use tokio::task::JoinHandle;
use tokio::time::timeout;

/// How long the database may take to answer.
const PATIENCE: Duration = Duration::from_secs(5);

/// Tell systemd again and again that the hub is well. With a `db`, only while
/// that answers: each request needs it. Does nothing if systemd doesn't watch.
pub fn spawn(db: Option<SqlitePool>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let Some(period) = systemd::watchdog_period() else {
            return;
        };
        loop {
            let well = match &db {
                Some(db) => is_well(db).await,
                None => true,
            };
            if !well {
                tracing::error!("the database doesn't answer; systemd will restart the hub");
            } else if let Err(e) = systemd::pet() {
                tracing::warn!("telling systemd's watchdog: {e}");
            }
            tokio::time::sleep(period).await;
        }
    })
}

/// Whether the database answers in time.
pub async fn is_well(db: &SqlitePool) -> bool {
    // A table, so that it reads the file.
    let read = sqlx::query("SELECT 1 FROM hosts LIMIT 1").fetch_optional(db);
    matches!(timeout(PATIENCE, read).await, Ok(Ok(_)))
}
