//! The hub's HTTP router and shared state.

use std::sync::Arc;

use axum::Router;
use axum::routing::get;
use sqlx::SqlitePool;

use crate::agents::enroll::EnrollLimiter;
use crate::agents::identity::Identity;
use crate::auth;
use crate::auth::limiter::Limiter;
use crate::clock::Clock;
use crate::config::Config;
use crate::{diag, hosts};

/// State shared by all handlers.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub clock: Arc<dyn Clock>,
    pub db: SqlitePool,
    /// Failed sign-in counts; in memory, so a restart clears them.
    pub limiter: Arc<Limiter>,
    /// The hub's TLS certificate for the agent listener.
    pub identity: Arc<Identity>,
    /// Failed enrollment counts on the agent listener; in memory.
    pub enroll_limiter: Arc<EnrollLimiter>,
}

impl AppState {
    pub fn new(config: Config, clock: Arc<dyn Clock>, db: SqlitePool, identity: Identity) -> Self {
        Self {
            config: Arc::new(config),
            clock,
            db,
            limiter: Arc::new(Limiter::default()),
            identity: Arc::new(identity),
            enroll_limiter: Arc::new(EnrollLimiter::default()),
        }
    }
}

/// Build the router for the web UI and API listener.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .merge(auth::api::routes())
        .merge(diag::routes())
        .merge(hosts::api::routes())
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}
