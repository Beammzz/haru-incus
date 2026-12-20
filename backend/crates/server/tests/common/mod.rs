//! Helpers shared by the integration tests.
#![allow(dead_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use server::app::AppState;
use server::clock::SystemClock;
use server::config::Config;

pub fn test_config() -> Config {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "incus-ui-test-{}-{}.toml",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(
        &path,
        r#"
bind = "127.0.0.1:0"
agent_bind = "127.0.0.1:0"
public_origin = "https://incus.example.com"
data_dir = "/tmp/incus-ui-test"
"#,
    )
    .unwrap();
    let config = Config::load(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    config
}

/// An `AppState` with the system clock and a private in-memory database.
pub async fn state() -> AppState {
    AppState {
        config: Arc::new(test_config()),
        clock: Arc::new(SystemClock),
        db: server::db::open_in_memory().await.unwrap(),
    }
}
