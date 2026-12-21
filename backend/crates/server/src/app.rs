//! The hub's HTTP router and shared state.

use std::convert::Infallible;
use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::map_response;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use sqlx::SqlitePool;
use tokio::sync::broadcast;
use tower::{ServiceExt, service_fn};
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

/// The static file service: files from `dir`; for a missing path, `index.html`
/// if it could be an app route (no `.` in its last segment), else a plain 404
/// (a missing `/favicon.ico` or `/main.dart.js.map` must not answer HTML).
/// `ServeDir` rejects `..` components (also percent-encoded).
fn static_files(dir: &Path) -> Router {
    let index = ServeFile::new(dir.join("index.html"));
    let spa = service_fn(move |req: Request| {
        let index = index.clone();
        async move {
            let last = req.uri().path().rsplit('/').next().unwrap_or("");
            if last.contains('.') {
                return Ok::<_, Infallible>(StatusCode::NOT_FOUND.into_response());
            }
            Ok(index
                .oneshot(req)
                .await
                .unwrap_or_else(|never| match never {})
                .map(Body::new))
        }
    });
    Router::new()
        .fallback_service(ServeDir::new(dir).fallback(spa))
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

/// Headers on every static response (files, the index fallback, 304s, 404s).
/// `no-cache` means "revalidate", not "don't store": the browser keeps a copy and
/// asks with `If-Modified-Since`, which is a cheap 304. Without it the browser
/// would guess freshness from `Last-Modified`, and a build in the Nix store has
/// a 1970 mtime, so it would keep an old `main.dart.js` after an upgrade.
async fn static_headers(mut res: Response) -> Response {
    let headers = res.headers_mut();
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
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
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
