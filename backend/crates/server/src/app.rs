//! The hub's HTTP router and shared state.

use std::sync::Arc;

use std::path::Path;

use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderValue, header};
use axum::middleware::map_response;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use sqlx::SqlitePool;
use tokio::sync::broadcast;
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

use crate::agents::enroll::EnrollLimiter;
use crate::agents::identity::Identity;
use crate::agents::registry::Registry;
use crate::agents::rpc::LinkTiming;
use crate::auth;
use crate::auth::limiter::Limiter;
use crate::clock::Clock;
use crate::config::Config;
use crate::error::ApiError;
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

/// What the browser may load. The Flutter web build needs its own scripts
/// plus WebAssembly (CanvasKit), inline styles, and `data:`/`blob:` images,
/// fonts and workers; nothing may come from another origin.
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; \
    script-src 'self' 'wasm-unsafe-eval'; \
    style-src 'self' 'unsafe-inline'; \
    img-src 'self' data: blob:; \
    font-src 'self' data:; \
    connect-src 'self'; \
    worker-src 'self' blob:; \
    object-src 'none'; \
    base-uri 'self'; \
    frame-ancestors 'none'";

/// Build the router for the web UI and API listener.
///
/// Everything no route matches goes to [`fallback`]: unknown `/api/` paths
/// answer a JSON 404; other paths come from `Config::web_dir` (a file, else
/// `index.html` so deep links load the app). Without a `web_dir` they answer
/// the same JSON 404.
pub fn router(state: AppState) -> Router {
    let web = state.config.web_dir.as_deref().map(static_files);
    Router::new()
        .route("/healthz", get(healthz))
        .merge(auth::api::routes())
        .merge(diag::routes())
        .merge(events::routes())
        .merge(hosts::api::routes())
        .merge(instances::api::routes())
        .merge(jobs::routes())
        .fallback(move |req: Request| {
            let web = web.clone();
            async move { fallback(web, req).await }
        })
        .with_state(state)
}

/// The static file service: files from `dir`, `index.html` for anything
/// else. `ServeDir` rejects `..` components (also percent-encoded).
fn static_files(dir: &Path) -> Router {
    let files = ServeDir::new(dir).fallback(ServeFile::new(dir.join("index.html")));
    Router::new()
        .fallback_service(files)
        .layer(map_response(static_headers))
}

async fn fallback(web: Option<Router>, req: Request) -> Response {
    let path = req.uri().path();
    let is_api = path == "/api" || path.starts_with("/api/");
    match web {
        Some(web) if !is_api => web
            .oneshot(req)
            .await
            .unwrap_or_else(|never| match never {}),
        _ => ApiError::NO_SUCH_ENDPOINT.into_response(),
    }
}

/// Security headers on every static response; the page itself (`index.html`,
/// direct or as the fallback) is never cached, so a new build shows at once.
async fn static_headers(mut res: Response) -> Response {
    let headers = res.headers_mut();
    let is_page = headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|t| t.as_bytes().starts_with(b"text/html"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if is_page {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    res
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
