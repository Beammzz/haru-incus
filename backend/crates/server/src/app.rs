//! The hub's HTTP router and shared state.

use std::collections::HashMap;
use std::convert::Infallible;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::{Next, from_fn, from_fn_with_state, map_response};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use tokio::sync::broadcast;
use tower::{ServiceExt, service_fn};
use tower_http::services::{ServeDir, ServeFile};

use crate::agents::enroll::EnrollLimiter;
use crate::agents::identity::Identity;
use crate::agents::registry::Registry;
use crate::agents::rpc::LinkTiming;
use crate::auth::limiter::Limiter;
use crate::auth::{self, guard};
use crate::clock::Clock;
use crate::cloud_init::snippets;
use crate::config::Config;
use crate::error::ApiError;
use crate::events::{self, AppEvent};
use crate::images::{self, Images};
use crate::instances::cache::Cache;
use crate::jobs::Jobs;
use crate::metrics::Metrics;
use crate::oci::lock::{self, Locks};
use crate::oci::registry::Registries;
use crate::oci::{steps, swap};
use crate::packages::{self, Packages};
use crate::updates::{self, Updates};
use crate::{
    access_log, diag, files, host_logs, hosts, instances, jobs, keys, local_images, metrics,
    networks, oci, profiles, projects, rdp, shells, storage, tasks, transfers, watchdog,
};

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
    /// Usage of hosts and instances (kept by `metrics::spawn`).
    pub metrics: Arc<Metrics>,
    /// Background jobs following Incus operations.
    pub jobs: Arc<Jobs>,
    /// Host NixOS update checks, run watcher, and rollout manager.
    pub updates: Arc<Updates>,
    /// Asks the OCI registries for digests.
    pub oci: Arc<Registries>,
    /// The image list of the public image server.
    pub images: Arc<Images>,
    /// Asks the distros whether they have a package.
    pub packages: Arc<Packages>,
    /// Keeps writes on an instance and its updates and rollbacks apart.
    pub locks: Arc<Locks>,
    /// How long a swapped-in container must keep running
    /// ([`swap::SETTLE`]; tests lower it).
    pub swap_settle: Duration,
    /// How long a swap waits for the cleanup of a container that crashed
    /// ([`steps::HOOK_WAIT`]; tests lower it).
    pub hook_wait: Duration,
    /// How long a swap waits for a host whose link is lost
    /// ([`steps::LINK_WAIT`]; tests lower it).
    pub link_wait: Duration,
    /// How long a save waits in its request for the host's turn
    /// ([`lock::TURN_WAIT`]; tests lower it).
    pub turn_wait: Duration,
    /// Changes the hub makes itself (jobs, instance cache), for the event
    /// stream. Agent and host events come from `registry.subscribe()`.
    pub changes: broadcast::Sender<AppEvent>,
    /// How often an open socket (events, shells) is pinged
    /// ([`events::PING_EVERY`]; tests lower it).
    pub ping_every: Duration,
    /// Token hashes of the sessions that signed out, so their open sockets end
    /// at once.
    pub ended_sessions: broadcast::Sender<String>,
    /// Ids of API keys that were changed, rotated or deleted, so their open
    /// sockets react at once.
    pub key_changes: broadcast::Sender<i64>,
    /// Per-key request rate limit, open socket cap, and `last_used` throttle.
    pub key_limits: Arc<keys::limits::KeyLimits>,
    /// How often an open socket's session is checked again
    /// ([`guard::CHECK_EVERY`]; tests lower it).
    pub session_check: Duration,
    /// How long a shell is kept for a client that is silent or doesn't read
    /// ([`shells::SILENCE`]; tests lower it).
    pub shell_silence: Duration,
    /// How long a host shell may go without typing
    /// ([`shells::HOST_IDLE`]; tests lower it).
    pub host_shell_idle: Duration,
    /// In-memory quick-connect RDP tokens, revocation channel, and gateway rate limiter.
    pub rdp: Arc<rdp::RdpState>,
}

impl AppState {
    pub fn new(config: Config, clock: Arc<dyn Clock>, db: SqlitePool, identity: Identity) -> Self {
        let changes = events::channel();
        let registry = Arc::new(Registry::new(clock.clone(), LinkTiming::default()));
        let jobs = Arc::new(Jobs::new(clock.clone(), changes.clone(), db.clone()));
        let updates = Arc::new(Updates::new(
            db.clone(),
            registry.clone(),
            jobs.clone(),
            clock.clone(),
            changes.clone(),
        ));
        Self {
            config: Arc::new(config),
            registry,
            jobs,
            updates,
            instances: Arc::new(Cache::new(changes.clone())),
            metrics: Arc::default(),
            oci: Arc::default(),
            images: Arc::new(Images::new(images::SERVER.parse().expect("a valid URL"))),
            packages: Arc::new(Packages::new(Default::default())),
            locks: Arc::default(),
            swap_settle: swap::SETTLE,
            hook_wait: steps::HOOK_WAIT,
            link_wait: steps::LINK_WAIT,
            turn_wait: lock::TURN_WAIT,
            changes,
            ping_every: events::PING_EVERY,
            ended_sessions: broadcast::channel(guard::CAPACITY).0,
            key_changes: broadcast::channel(guard::CAPACITY).0,
            key_limits: Arc::default(),
            session_check: guard::CHECK_EVERY,
            shell_silence: shells::SILENCE,
            host_shell_idle: shells::HOST_IDLE,
            rdp: Arc::default(),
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
    form-action 'self'; \
    frame-ancestors 'none'";

/// `Strict-Transport-Security` for every response. TLS is terminated at the
/// reverse proxy, but the header still reaches the browser over the proxied
/// HTTPS connection, so the browser pins HTTPS for two years and won't make
/// the cleartext first hop that sslstrip needs. `includeSubDomains` is safe:
/// it scopes only to `incus.*`, which has no sub-hosts. No `preload` (that
/// needs a separate submission to the browser preload list).
const STRICT_TRANSPORT_SECURITY: &str = "max-age=63072000; includeSubDomains";

/// Build the router for the web UI and API listener.
///
/// Everything no route matches goes to [`fallback`]: unknown `/api/` paths
/// answer a JSON 404; other paths come from `Config::web_dir` (a file, else
/// `index.html` so deep links load the app). Without a `web_dir` they answer
/// the same JSON 404.
pub fn router(state: AppState) -> Router {
    let web = state.config.web_dir.as_deref().map(static_files);
    let mut api = Router::new()
        .route("/healthz", get(healthz))
        .merge(auth::api::routes());
    if state.config.diag {
        api = api.merge(diag::routes());
    }
    api.merge(events::routes())
        .merge(files::routes())
        .merge(host_logs::routes())
        .merge(hosts::api::routes())
        .merge(images::routes())
        .merge(instances::api::routes())
        .merge(jobs::routes())
        .merge(keys::api::routes())
        .merge(local_images::routes())
        .merge(metrics::api::routes())
        .merge(networks::routes())
        .merge(oci::routes())
        .merge(packages::routes())
        .merge(profiles::routes())
        .merge(projects::routes())
        .merge(rdp::api::routes())
        .merge(rdp::gateway::routes())
        .merge(shells::routes())
        .merge(snippets::routes())
        .merge(storage::routes())
        .merge(tasks::routes())
        .merge(transfers::routes())
        .merge(updates::api::routes())
        .fallback(move |req: Request| {
            let web = web.clone();
            async move { fallback(web, req).await }
        })
        // Records API key activity and passes `KeyUse` to `access_log`.
        .layer(from_fn_with_state(state.clone(), keys::activity::record))
        // Last, so it sees every request, unmatched ones included.
        .layer(from_fn_with_state(state.clone(), access_log::log))
        // On every response; outermost so none can skip them.
        .layer(map_response(safe_headers))
        .with_state(state)
}

/// The static file service: files from `dir`; for a missing path, `index.html`
/// if it could be an app route (no `.` in its last segment), else a plain 404
/// (a missing `/favicon.ico` or `/main.dart.js.map` must not answer HTML).
/// `ServeDir` rejects `..` components (also percent-encoded).
///
/// Every file gets a strong `ETag` from a SHA-256 of its content, hashed once
/// here (at startup); see [`etags`].
fn static_files(dir: &Path) -> Router {
    let tags = Arc::new(hash_files(dir));
    let index = ServeFile::new(dir.join("index.html"));
    let spa = service_fn(move |req: Request| {
        let index = index.clone();
        async move {
            let last = req.uri().path().rsplit('/').next().unwrap_or("");
            if last.contains('.') {
                return Ok::<_, Infallible>(StatusCode::NOT_FOUND.into_response());
            }
            let mut res = index
                .oneshot(req)
                .await
                .unwrap_or_else(|never| match never {})
                .map(Body::new);
            res.extensions_mut().insert(SpaIndex);
            Ok(res)
        }
    });
    Router::new()
        .fallback_service(ServeDir::new(dir).fallback(spa))
        .layer(from_fn(move |req, next| etags(tags.clone(), req, next)))
        .layer(map_response(static_headers))
}

/// Marks a response as the `index.html` served for an app route.
#[derive(Clone, Copy)]
struct SpaIndex;

/// Strong `ETag`s (`"<sha256 hex>"`) of the files under `dir`, keyed by their
/// path relative to it with `/` separators. A file that can't be read gets no
/// tag (it is still served, just revalidated in full).
fn hash_files(dir: &Path) -> HashMap<String, HeaderValue> {
    fn walk(root: &Path, dir: &Path, out: &mut HashMap<String, HeaderValue>) {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) => {
                tracing::warn!("web_dir: can't list {}: {e}", dir.display());
                return;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
                continue;
            }
            let Some(key) = path
                .strip_prefix(root)
                .ok()
                .and_then(|rel| rel.to_str())
                .map(|rel| rel.replace(std::path::MAIN_SEPARATOR, "/"))
            else {
                continue;
            };
            match std::fs::read(&path) {
                Ok(bytes) => {
                    let tag = format!("\"{}\"", hex::encode(Sha256::digest(&bytes)));
                    out.insert(
                        key,
                        HeaderValue::try_from(tag).expect("hex is a valid header"),
                    );
                }
                Err(e) => tracing::warn!("web_dir: can't read {}: {e}", path.display()),
            }
        }
    }
    let mut out = HashMap::new();
    walk(dir, dir, &mut out);
    out
}

/// The file `ServeDir` serves for a request path: percent-decoded, without the
/// leading `/`, and `index.html` for a directory.
fn file_key(path: &str) -> String {
    let path = percent_encoding::percent_decode_str(path).decode_utf8_lossy();
    let mut key = path.trim_start_matches('/').to_owned();
    if key.is_empty() || key.ends_with('/') {
        key.push_str("index.html");
    }
    key
}

/// Content-hash `ETag`s instead of `Last-Modified`: a Nix-store build has a
/// 1970 mtime on every file, so a date (or size + mtime) misses a same-size
/// change such as `flutter_bootstrap.js` or `version.json` after an upgrade.
/// `If-Modified-Since` is ignored and `Last-Modified` dropped; a matching
/// `If-None-Match` turns a `200` into a `304`.
async fn etags(tags: Arc<HashMap<String, HeaderValue>>, mut req: Request, next: Next) -> Response {
    let key = file_key(req.uri().path());
    let if_none_match = req.headers_mut().remove(header::IF_NONE_MATCH);
    req.headers_mut().remove(header::IF_MODIFIED_SINCE);
    let mut res = next.run(req).await;
    res.headers_mut().remove(header::LAST_MODIFIED);
    let key = if res.extensions().get::<SpaIndex>().is_some() {
        "index.html"
    } else {
        key.as_str()
    };
    let Some(tag) = tags.get(key) else {
        return res;
    };
    if !matches!(res.status(), StatusCode::OK | StatusCode::PARTIAL_CONTENT) {
        return res;
    }
    res.headers_mut().insert(header::ETAG, tag.clone());
    if res.status() == StatusCode::OK && matches_any(if_none_match.as_ref(), tag) {
        // `static_headers` adds the rest on the way out.
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, tag.clone())]).into_response();
    }
    res
}

/// `If-None-Match` matches: `*`, or a listed tag equal to `tag` (weak
/// comparison, so a `W/` prefix is ignored).
fn matches_any(if_none_match: Option<&HeaderValue>, tag: &HeaderValue) -> bool {
    let Some(list) = if_none_match.and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let tag = tag.to_str().unwrap_or_default();
    list.split(',')
        .map(str::trim)
        .any(|t| t == "*" || t.strip_prefix("W/").unwrap_or(t) == tag)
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
/// asks with `If-None-Match` (the content-hash `ETag` from [`etags`]), which is
/// a cheap 304. Without it the browser could treat an old `main.dart.js` as
/// fresh after an upgrade.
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

/// The headers of every response: API, static files and errors alike. One that
/// its handler has set stays.
async fn safe_headers(mut res: Response) -> Response {
    let headers = res.headers_mut();
    for (name, value) in [
        (header::STRICT_TRANSPORT_SECURITY, STRICT_TRANSPORT_SECURITY),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        // For what has no policy of its own, such as JSON opened as a page.
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; frame-ancestors 'none'",
        ),
        (header::X_FRAME_OPTIONS, "DENY"),
        // What the API says is for the one who asked, now.
        (header::CACHE_CONTROL, "no-store"),
        (
            HeaderName::from_static("cross-origin-opener-policy"),
            "same-origin",
        ),
        (
            HeaderName::from_static("cross-origin-resource-policy"),
            "same-origin",
        ),
        (
            HeaderName::from_static("permissions-policy"),
            "camera=(), geolocation=(), microphone=(), payment=(), usb=()",
        ),
    ] {
        headers
            .entry(name)
            .or_insert_with(|| HeaderValue::from_static(value));
    }
    res
}

/// Whether the hub works: it answers, and so does its database.
#[utoipa::path(
    get,
    path = "/healthz",
    operation_id = "healthz",
    summary = "Health check",
    tag = "diag",
    responses(
        (status = 200, description = "`ok`", content_type = "text/plain", body = String),
        (status = 503, description = "The database doesn't answer", content_type = "text/plain", body = String),
    ),
)]
pub async fn healthz(State(state): State<AppState>) -> (StatusCode, &'static str) {
    if watchdog::is_well(&state.db).await {
        (StatusCode::OK, "ok")
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "the database doesn't answer",
        )
    }
}
