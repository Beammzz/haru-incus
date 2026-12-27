//! The endpoints of the Dashboard and of Settings → Metrics.

use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::export::{self, is_online};
use super::history::{self, MetricsHistory, MetricsRange};
use super::settings::{self, KEEP_DAYS};
use crate::app::AppState;
use crate::auth::extract::{AuthUser, FreshAuthUser};
use crate::auth::session::unix;
use crate::error::{ApiError, ErrorResponse};
use crate::keys::access::{Area, Level};
use crate::keys::extract::{Allow, Permission};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/metrics", get(export::metrics))
        .route("/api/v1/metrics/hosts", get(hosts))
        .route("/api/v1/metrics/instances", get(instances))
        .route("/api/v1/settings/metrics", get(show).patch(update))
        .route("/api/v1/settings/metrics/token", post(new_token))
}

pub struct ReadHosts;

impl Permission for ReadHosts {
    const AREA: Area = Area::Hosts;
    const LEVEL: Level = Level::Read;
}

pub struct ReadInstances;

impl Permission for ReadInstances {
    const AREA: Area = Area::Instances;
    const LEVEL: Level = Level::Read;
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct HistoryQuery {
    /// `live` is the last 5 minutes. One that is longer than the history is
    /// kept is a `400`.
    #[param(inline)]
    range: MetricsRange,
}

/// `GET /api/v1/metrics/hosts?range=` → `MetricsHistory`.
#[utoipa::path(
    get,
    path = "/api/v1/metrics/hosts",
    operation_id = "hostMetrics",
    summary = "What the hosts used over time",
    tag = "metrics",
    security(("bearer" = []), ("cookie" = [])),
    params(HistoryQuery),
    responses(
        (status = 200, description = "Every host the caller sees, by name", body = MetricsHistory),
        (status = 400, description = "Unknown range, or longer than the history is kept", body = ErrorResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "The API key may not do this (`key_forbidden`)", body = ErrorResponse),
    ),
)]
pub async fn hosts(
    State(state): State<AppState>,
    caller: Allow<ReadHosts>,
    query: Result<Query<HistoryQuery>, QueryRejection>,
) -> Result<Json<MetricsHistory>, ApiError> {
    let Query(HistoryQuery { range }) = query.map_err(|_| ApiError::BAD_QUERY)?;
    if range.days() > settings::load(&state.db).await?.keep_days {
        return Err(ApiError::bad_request(
            "range: longer than the history is kept",
        ));
    }
    let mut ids: Vec<String> = sqlx::query_scalar("SELECT id FROM hosts ORDER BY name")
        .fetch_all(&state.db)
        .await?;
    ids.retain(|id| caller.sees(id));
    let now = unix(state.clock.now());
    let history = history::read(&state.metrics, &state.db, ids, range, now).await?;
    Ok(Json(history))
}

/// What a running instance uses now.
#[derive(Debug, Serialize, ToSchema)]
pub struct InstanceUsage {
    host_id: String,
    #[schema(required = false)]
    project: String,
    name: String,
    /// Part of what it may use, 0 to 1; null for the first half a minute.
    #[schema(required = true)]
    cpu: Option<f64>,
    /// Bytes.
    memory_used: u64,
    /// Bytes; null when unknown.
    #[schema(required = true)]
    memory_total: Option<u64>,
}

/// `GET /api/v1/metrics/instances` → `[InstanceUsage]`.
#[utoipa::path(
    get,
    path = "/api/v1/metrics/instances",
    operation_id = "instanceMetrics",
    summary = "What the running instances use now",
    tag = "metrics",
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 200, description = "The running instances of the hosts that are online, at most 30 seconds old", body = Vec<InstanceUsage>),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "The API key may not do this (`key_forbidden`)", body = ErrorResponse),
    ),
)]
pub async fn instances(
    State(state): State<AppState>,
    caller: Allow<ReadInstances>,
) -> Result<Json<Vec<InstanceUsage>>, ApiError> {
    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM hosts ORDER BY name")
        .fetch_all(&state.db)
        .await?;
    let seen = ids
        .into_iter()
        .filter(|id| caller.sees(id) && is_online(&state, id));
    let mut all = Vec::new();
    for host_id in seen {
        for (project, name, now) in state.metrics.instances(&host_id) {
            if !caller.sees_instance(&host_id, project.name()) {
                continue;
            }
            all.push(InstanceUsage {
                host_id: host_id.clone(),
                project: project.name().to_owned(),
                name,
                cpu: now.cpu.map(|v| (v * 10_000.0).round() / 10_000.0),
                memory_used: now.memory_used,
                memory_total: now.memory_total,
            });
        }
    }
    Ok(Json(all))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MetricsSettings {
    /// 7, 30 or 90.
    keep_days: i64,
    /// Whether `/metrics` is open for Prometheus.
    prometheus: bool,
    /// Whether a token for it was made.
    has_token: bool,
    /// When it was last read, in unix seconds; null if not since the hub started.
    #[schema(required = true)]
    last_read_at: Option<i64>,
}

async fn current(state: &AppState) -> Result<Json<MetricsSettings>, ApiError> {
    let s = settings::load(&state.db).await?;
    Ok(Json(MetricsSettings {
        keep_days: s.keep_days,
        prometheus: s.export,
        has_token: s.token_hash.is_some(),
        last_read_at: state.metrics.last_read(),
    }))
}

/// `GET /api/v1/settings/metrics` → `MetricsSettings`.
#[utoipa::path(
    get,
    path = "/api/v1/settings/metrics",
    operation_id = "metricsSettings",
    summary = "How long the history is kept, and the export for Prometheus",
    tag = "metrics",
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 200, description = "The settings", body = MetricsSettings),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
    ),
)]
pub async fn show(
    State(state): State<AppState>,
    _user: AuthUser,
) -> Result<Json<MetricsSettings>, ApiError> {
    current(&state).await
}

/// Only what is given changes.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateMetricsSettings {
    /// 7, 30 or 90. Less than now deletes what is older at once.
    #[schema(nullable = false)]
    keep_days: Option<i64>,
    /// Turning it on needs a fresh TOTP code.
    #[schema(nullable = false)]
    prometheus: Option<bool>,
}

/// `PATCH /api/v1/settings/metrics` → `MetricsSettings`.
#[utoipa::path(
    patch,
    path = "/api/v1/settings/metrics",
    operation_id = "updateMetricsSettings",
    summary = "Change how long the history is kept, or open and close the export",
    tag = "metrics",
    security(("bearer" = []), ("cookie" = [])),
    request_body = UpdateMetricsSettings,
    responses(
        (status = 200, description = "The settings as they are now", body = MetricsSettings),
        (status = 400, description = "Not 7, 30 or 90 days, or a bad body", body = ErrorResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "Fresh TOTP required, or CSRF check failed", body = ErrorResponse),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    user: AuthUser,
    body: Result<Json<UpdateMetricsSettings>, JsonRejection>,
) -> Result<Json<MetricsSettings>, ApiError> {
    let Ok(Json(req)) = body else {
        return Err(ApiError::bad_request(
            "expected a JSON body with the documented fields only",
        ));
    };
    if req.keep_days.is_some_and(|d| !KEEP_DAYS.contains(&d)) {
        return Err(ApiError::bad_request("keep_days: must be 7, 30 or 90"));
    }
    let before = settings::load(&state.db).await?;
    if req.prometheus == Some(true) && !before.export && !user.fresh {
        return Err(ApiError::REAUTH_REQUIRED);
    }
    settings::change(&state.db, req.keep_days, req.prometheus).await?;
    if let Some(days) = req.keep_days.filter(|d| *d < before.keep_days) {
        history::prune(&state.db, unix(state.clock.now()), days).await?;
    }
    current(&state).await
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MetricsToken {
    /// Shown once.
    token: String,
}

/// `POST /api/v1/settings/metrics/token` → `MetricsToken` (`Cache-Control: no-store`).
#[utoipa::path(
    post,
    path = "/api/v1/settings/metrics/token",
    operation_id = "newMetricsToken",
    summary = "Make a token for the export; the one before ends",
    tag = "metrics",
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 200, description = "The token", body = MetricsToken),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "Fresh TOTP required, or CSRF check failed", body = ErrorResponse),
    ),
)]
pub async fn new_token(
    State(state): State<AppState>,
    _user: FreshAuthUser,
) -> Result<Response, ApiError> {
    let token = settings::new_token(&state.db).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(MetricsToken { token }),
    )
        .into_response())
}
