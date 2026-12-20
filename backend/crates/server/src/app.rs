//! The hub's HTTP router and shared state.

use std::sync::Arc;

use axum::Router;
use axum::routing::get;

use crate::config::Config;
use crate::diag;

/// State shared by all handlers. Later tasks add the clock and the database.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
}

/// Build the router for the web UI and API listener.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .merge(diag::routes())
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}
