//! Helpers shared by the integration tests.
#![allow(dead_code)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use server::agents::identity::Identity;
use server::app::AppState;
use server::clock::SystemClock;
use server::config::Config;

pub mod hub;
pub mod incus;
pub mod oci;
pub mod registry;
pub mod temp;
pub mod tls;
pub mod updates;
pub mod web;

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

/// Captures what the hub logs on this thread until the guard is dropped. Tests
/// run on a current-thread runtime, so every task the hub spawns is covered.
pub struct LogCapture {
    buf: Arc<std::sync::Mutex<Vec<u8>>>,
    _guard: tracing::subscriber::DefaultGuard,
}

pub fn capture_logs() -> LogCapture {
    capture_logs_with("info")
}

/// [`capture_logs`] with a `RUST_LOG`-style filter.
pub fn capture_logs_with(filter: &str) -> LogCapture {
    // While `tracing` knows only one subscriber, the first thread to log a line
    // decides whether it is ever logged, even if that thread has none.
    static SECOND: OnceLock<tracing::Dispatch> = OnceLock::new();
    SECOND.get_or_init(|| tracing::Dispatch::new(tracing_subscriber::registry()));

    #[derive(Clone)]
    struct Sink(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buf = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Sink(buf.clone());
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || sink.clone())
        .with_ansi(false)
        .with_env_filter(filter)
        .finish();
    LogCapture {
        buf,
        _guard: tracing::subscriber::set_default(subscriber),
    }
}

impl LogCapture {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.buf.lock().unwrap()).into_owned()
    }
}
