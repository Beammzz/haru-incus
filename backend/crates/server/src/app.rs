//! The hub's HTTP router and shared state.

use std::sync::Arc;

use axum::Router;
use axum::routing::get;
use sqlx::SqlitePool;
use tokio::sync::broadcast;

use crate::agents::enroll::EnrollLimiter;
use crate::agents::identity::Identity;
use crate::agents::registry::Registry;
use crate::agents::rpc::LinkTiming;
use crate::auth;
use crate::auth::limiter::Limiter;
use crate::clock::Clock;
use crate::config::Config;
use crate::events::{self, AppEvent};
use crate::instances::cache::Cache;
use crate::jobs::Jobs;
use crate::{diag, hosts, instances, jobs};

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
    /// Live agent links and host status.
    pub registry: Arc<Registry>,
    /// The instance list per host (kept fresh by `instances::cache::spawn`).
    pub instances: Arc<Cache>,
    /// Background jobs following Incus operations.
    pub jobs: Arc<Jobs>,
    /// Changes the hub makes itself (jobs, instance cache), for the event
    /// stream. Agent and host events come from `registry.subscribe()`.
    pub changes: broadcast::Sender<AppEvent>,
}

impl AppState {
    pub fn new(config: Config, clock: Arc<dyn Clock>, db: SqlitePool, identity: Identity) -> Self {
        let changes = events::channel();
        Self {
            config: Arc::new(config),
            registry: Arc::new(Registry::new(clock.clone(), LinkTiming::default())),
            jobs: Arc::new(Jobs::new(clock.clone(), changes.clone())),
            instances: Arc::new(Cache::new(changes.clone())),
            changes,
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
        .merge(events::routes())
        .merge(hosts::api::routes())
        .merge(instances::api::routes())
        .merge(jobs::routes())
        .with_state(state)
}

/// Liveness check.
#[utoipa::path(
    get,
    path = "/healthz",
    operation_id = "healthz",
    summary = "Liveness check",
    tag = "diag",
    responses((status = 200, description = "`ok`", content_type = "text/plain", body = String)),
)]
pub async fn healthz() -> &'static str {
    "ok"
}
