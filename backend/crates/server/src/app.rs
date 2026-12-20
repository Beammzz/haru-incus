//! The hub's HTTP router and shared state.

use std::sync::Arc;

use axum::Router;
use axum::routing::get;
use sqlx::SqlitePool;

use crate::auth;
use crate::auth::limiter::Limiter;
use crate::clock::Clock;
use crate::config::Config;
use crate::diag;

/// State shared by all handlers.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub clock: Arc<dyn Clock>,
    pub db: SqlitePool,
    /// Failed sign-in counts; in memory, so a restart clears them.
    pub limiter: Arc<Limiter>,
}

impl AppState {
    pub fn new(config: Config, clock: Arc<dyn Clock>, db: SqlitePool) -> Self {
        Self {
            config: Arc::new(config),
            clock,
            db,
            limiter: Arc::new(Limiter::default()),
        }
    }
}

/// Build the router for the web UI and API listener.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .merge(auth::api::routes())
        .merge(diag::routes())
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}
