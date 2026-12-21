//! Helpers shared by the integration tests.
#![allow(dead_code)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use server::agents::identity::Identity;
use server::app::AppState;
use server::clock::SystemClock;
use server::config::Config;

pub mod hub;
pub mod tls;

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
agent_urls = ["https://192.0.2.10:8485"]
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
    state_with(test_config(), Arc::new(SystemClock)).await
}

/// An `AppState` with the given config and clock and a private in-memory database.
pub async fn state_with(config: Config, clock: Arc<dyn server::clock::Clock>) -> AppState {
    AppState::new(
        config,
        clock,
        server::db::open_in_memory().await.unwrap(),
        identity(),
    )
}

/// One hub identity for the whole test binary (making a key takes a moment).
pub fn identity() -> Identity {
    static ID: OnceLock<Identity> = OnceLock::new();
    ID.get_or_init(|| Identity::generate(&[]).unwrap()).clone()
}
