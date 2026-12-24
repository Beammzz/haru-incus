//! `/api/v1/keys`: create, list, change, rotate and delete API keys.
//!
//! Only a person's session (`AuthUser` / `FreshAuthUser`) may reach these
//! endpoints; API keys never manage keys.

use std::collections::BTreeSet;

use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::extract::{AuthUser, FreshAuthUser};
use crate::auth::session::unix;
use crate::error::{ApiError, ErrorResponse};
use crate::keys::access::{HOST_SHELL_SECS, KeyHosts, Level, Permissions, ReadLevel};
use crate::keys::activity::{self, ActivityEntry};
use crate::keys::extract::Caller;
use crate::keys::store::{self, KeyPatch, KeyRecord, NewKey, PermissionsPatch, StoreError};

const DAY_SECS: i64 = 86_400;
const DEFAULT_EXPIRES_DAYS: i64 = 30;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/key", get(current))
        .route("/api/v1/keys", get(list).post(create))
        .route("/api/v1/keys/{id}", patch(update).delete(remove))
        .route("/api/v1/keys/{id}/secret", post(new_secret))
        .route("/api/v1/keys/{id}/activity", get(key_activity))
}

/// An API key as returned by the hub (never includes the token or its hash).
#[derive(Debug, Serialize, ToSchema)]
pub struct ApiKey {
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    pub all_hosts: bool,
    pub host_ids: Vec<String>,
    pub permissions: Permissions,
    /// Unix seconds when `host_shell` ends, or null when off.
    pub host_shell_until: Option<i64>,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds.
    pub expires_at: i64,
    /// Unix seconds of the last accepted use, or null if never used.
    pub last_used: Option<i64>,
    /// Client IP of the last accepted use, or null if never used.
    pub last_ip: Option<String>,
}

impl From<KeyRecord> for ApiKey {
    fn from(r: KeyRecord) -> Self {
        Self {
            id: r.id,
            name: r.name,
            enabled: r.enabled,
            all_hosts: r.all_hosts,
            host_ids: r.host_ids,
            permissions: r.permissions,
            host_shell_until: r.host_shell_until,
            created_at: r.created_at,
            expires_at: r.expires_at,
            last_used: r.last_used,
            last_ip: r.last_ip,
        }
    }
}

/// Request body for `POST /api/v1/keys`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateKey {
    /// 1 to 60 characters, no control characters. Spaces around it are cut off.
    pub name: String,
    /// Reach every host, including ones added later. Defaults to `false`.
    #[serde(default)]
    pub all_hosts: bool,
    /// Host ids this key may reach when `all_hosts` is `false`. Defaults to empty.
    #[serde(default)]
    pub host_ids: Vec<String>,
    /// Access per area. Omitted areas default to none/off.
    #[serde(default)]
    pub permissions: Permissions,
    /// Allow host shell for 1 hour from now. Defaults to `false`.
    #[serde(default)]
    pub host_shell: bool,
    /// Days until this key expires: `7`, `30` (default) or `90`.
    pub expires_in_days: Option<i64>,
}

/// Response body for `POST /api/v1/keys`. The `token` is shown only once.
#[derive(Debug, Serialize, ToSchema)]
pub struct CreatedKey {
    pub key: ApiKey,
    pub token: String,
}

/// Response body for `POST /api/v1/keys/{id}/secret`.
#[derive(Debug, Serialize, ToSchema)]
pub struct NewSecretResponse {
    pub token: String,
}

/// Partial permission changes for `PATCH /api/v1/keys/{id}`.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PermissionsUpdate {
    pub hosts: Option<ReadLevel>,
    pub instances: Option<Level>,
    pub settings: Option<ReadLevel>,
    pub logs: Option<ReadLevel>,
    pub system_logs: Option<ReadLevel>,
    pub snippets: Option<Level>,
    pub updates: Option<Level>,
    pub delete: Option<bool>,
    pub shell: Option<bool>,
}

/// Request body for `PATCH /api/v1/keys/{id}`. Only supplied fields change.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateKey {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub all_hosts: Option<bool>,
    pub host_ids: Option<Vec<String>>,
    pub permissions: Option<PermissionsUpdate>,
    /// `true` starts a new 1-hour window; `false` turns host shell off.
    pub host_shell: Option<bool>,
    /// Set the end date to `7`, `30` or `90` days from now.
    pub expires_in_days: Option<i64>,
}

fn validate_name(raw: &str) -> Result<String, ApiError> {
    let name = raw.trim();
    if !(1..=60).contains(&name.chars().count()) || name.chars().any(char::is_control) {
        return Err(ApiError::bad_request(
            "name: 1 to 60 characters, no control characters",
        ));
    }
    Ok(name.to_owned())
}

fn validate_expires_days(days: i64) -> Result<i64, ApiError> {
    if !matches!(days, 7 | 30 | 90) {
        return Err(ApiError::bad_request(
            "expires_in_days: must be 7, 30 or 90",
        ));
    }
    Ok(days)
}

fn known_id(id: Result<Path<i64>, PathRejection>) -> Result<i64, ApiError> {
    id.map(|Path(id)| id).map_err(|_| ApiError::KEY_NOT_FOUND)
}

fn map_store_error(err: StoreError) -> ApiError {
    match err {
        StoreError::NotFound => ApiError::KEY_NOT_FOUND,
        StoreError::NameTaken => ApiError::KEY_EXISTS,
        StoreError::TooMany => ApiError::TOO_MANY_KEYS,
        StoreError::UnknownHost => ApiError::bad_request("host_ids: unknown host id"),
        StoreError::ReauthRequired => ApiError::REAUTH_REQUIRED,
        StoreError::Other(e) => ApiError::from(e),
    }
}

/// `GET /api/v1/keys` → `[ApiKey]`, by name, ignoring case.
#[utoipa::path(
    get,
    path = "/api/v1/keys",
    operation_id = "listKeys",
    summary = "List the API keys",
    tag = "keys",
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 200, description = "The API keys by name (ignoring case)", body = Vec<ApiKey>),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
    ),
)]
pub async fn list(
    State(state): State<AppState>,
    _user: AuthUser,
) -> Result<Json<Vec<ApiKey>>, ApiError> {
    let records = store::list(&state.db).await?;
    Ok(Json(records.into_iter().map(ApiKey::from).collect()))
}

/// `POST /api/v1/keys` → `201 CreatedKey` (`Cache-Control: no-store`).
#[utoipa::path(
    post,
    path = "/api/v1/keys",
    operation_id = "createKey",
    summary = "Create an API key",
    tag = "keys",
    security(("bearer" = []), ("cookie" = [])),
    request_body = CreateKey,
    responses(
        (status = 201, description = "The created key and its one-time token", body = CreatedKey),
        (status = 400, description = "Bad name, host id, permissions, expiry or body", body = ErrorResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "Fresh TOTP required, or CSRF check failed", body = ErrorResponse),
        (status = 409, description = "Key name already exists or key limit reached", body = ErrorResponse),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    _user: FreshAuthUser,
    body: Result<Json<CreateKey>, JsonRejection>,
) -> Result<Response, ApiError> {
    // Never quote the rejection text, which may echo the body.
    let Ok(Json(req)) = body else {
        return Err(ApiError::bad_request(
            "expected a JSON body with the documented fields only",
        ));
    };
    let name = validate_name(&req.name)?;
    let days = validate_expires_days(req.expires_in_days.unwrap_or(DEFAULT_EXPIRES_DAYS))?;
    let host_set: BTreeSet<String> = req.host_ids.into_iter().collect();
    let hosts = if req.all_hosts {
        KeyHosts::All
    } else {
        KeyHosts::Only(host_set.clone())
    };
    let now = unix(state.clock.now());
    let new = NewKey {
        name,
        hosts,
        permissions: req.permissions,
        host_shell_until: req.host_shell.then_some(now + HOST_SHELL_SECS),
        expires_at: now + days * DAY_SECS,
    };

    let (record, token) = store::create_record(&state.db, &new, &host_set, now)
        .await
        .map_err(map_store_error)?;

    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(CreatedKey {
            key: ApiKey::from(record),
            token,
        }),
    )
        .into_response())
}

/// `PATCH /api/v1/keys/{id}` → `200 ApiKey`.
#[utoipa::path(
    patch,
    path = "/api/v1/keys/{id}",
    operation_id = "updateKey",
    summary = "Change an API key",
    tag = "keys",
    security(("bearer" = []), ("cookie" = [])),
    params(("id" = i64, Path, description = "API key id")),
    request_body = UpdateKey,
    responses(
        (status = 200, description = "The changed API key", body = ApiKey),
        (status = 400, description = "Bad name, host id, permissions, expiry or body", body = ErrorResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "Fresh TOTP required for more risk, or CSRF check failed", body = ErrorResponse),
        (status = 404, description = "No such API key", body = ErrorResponse),
        (status = 409, description = "Another API key has that name", body = ErrorResponse),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    user: AuthUser,
    id: Result<Path<i64>, PathRejection>,
    body: Result<Json<UpdateKey>, JsonRejection>,
) -> Result<Json<ApiKey>, ApiError> {
    let id = known_id(id)?;
    let Ok(Json(req)) = body else {
        return Err(ApiError::bad_request(
            "expected a JSON body with the documented fields only",
        ));
    };
    let name = req.name.as_deref().map(validate_name).transpose()?;
    let now = unix(state.clock.now());
    let expires_at = req
        .expires_in_days
        .map(validate_expires_days)
        .transpose()?
        .map(|days| now + days * DAY_SECS);
    let patch = KeyPatch {
        name,
        enabled: req.enabled,
        all_hosts: req.all_hosts,
        host_ids: req.host_ids.map(|ids| ids.into_iter().collect()),
        permissions: req.permissions.map(|p| PermissionsPatch {
            hosts: p.hosts,
            instances: p.instances,
            settings: p.settings,
            logs: p.logs,
            system_logs: p.system_logs,
            snippets: p.snippets,
            updates: p.updates,
            delete: p.delete,
            shell: p.shell,
        }),
        host_shell: req.host_shell,
        expires_at,
    };

    let updated = store::update(&state.db, id, &patch, now, user.fresh)
        .await
        .map_err(map_store_error)?;
    let _ = state.key_changes.send(id);
    Ok(Json(ApiKey::from(updated)))
}

/// `DELETE /api/v1/keys/{id}` → `204`.
#[utoipa::path(
    delete,
    path = "/api/v1/keys/{id}",
    operation_id = "deleteKey",
    summary = "Delete an API key",
    tag = "keys",
    security(("bearer" = []), ("cookie" = [])),
    params(("id" = i64, Path, description = "API key id")),
    responses(
        (status = 204, description = "The API key is gone"),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such API key", body = ErrorResponse),
    ),
)]
pub async fn remove(
    State(state): State<AppState>,
    _user: AuthUser,
    id: Result<Path<i64>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let id = known_id(id)?;
    if !store::delete(&state.db, id).await? {
        return Err(ApiError::KEY_NOT_FOUND);
    }
    let _ = state.key_changes.send(id);
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/v1/keys/{id}/secret` → `200 NewSecretResponse` (`Cache-Control: no-store`).
#[utoipa::path(
    post,
    path = "/api/v1/keys/{id}/secret",
    operation_id = "newKeySecret",
    summary = "Replace an API key's secret",
    tag = "keys",
    security(("bearer" = []), ("cookie" = [])),
    params(("id" = i64, Path, description = "API key id")),
    responses(
        (status = 200, description = "The new one-time token", body = NewSecretResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "Fresh TOTP required, or CSRF check failed", body = ErrorResponse),
        (status = 404, description = "No such API key", body = ErrorResponse),
    ),
)]
pub async fn new_secret(
    State(state): State<AppState>,
    _user: FreshAuthUser,
    id: Result<Path<i64>, PathRejection>,
) -> Result<Response, ApiError> {
    let id = known_id(id)?;
    let token = store::rotate_secret(&state.db, id)
        .await
        .map_err(map_store_error)?;
    let _ = state.key_changes.send(id);
    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(NewSecretResponse { token }),
    )
        .into_response())
}

/// What `GET /api/v1/key` returns to an API key about itself.
#[derive(Debug, Serialize, ToSchema)]
pub struct KeyInfo {
    pub name: String,
    pub all_hosts: bool,
    pub host_ids: Vec<String>,
    pub permissions: Permissions,
    /// Unix seconds when `host_shell` ends, or null when off.
    pub host_shell_until: Option<i64>,
    /// Unix seconds.
    pub expires_at: i64,
}

/// `GET /api/v1/key` → `200 KeyInfo` for an API key; `404` for a person.
#[utoipa::path(
    get,
    path = "/api/v1/key",
    operation_id = "currentKey",
    summary = "Show the API key used for this request",
    tag = "keys",
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 200, description = "This API key's scope and permissions", body = KeyInfo),
        (status = 401, description = "Not signed in, or the key is off or expired", body = ErrorResponse),
        (status = 404, description = "Request did not use an API key", body = ErrorResponse),
    ),
)]
pub async fn current(caller: Caller) -> Result<Json<KeyInfo>, ApiError> {
    let grant = caller.key().ok_or(ApiError::KEY_NOT_FOUND)?;
    let (all_hosts, host_ids) = match &grant.hosts {
        KeyHosts::All => (true, Vec::new()),
        KeyHosts::Only(ids) => (false, ids.iter().cloned().collect()),
    };
    Ok(Json(KeyInfo {
        name: grant.name.clone(),
        all_hosts,
        host_ids,
        permissions: grant.permissions,
        host_shell_until: grant.host_shell_until,
        expires_at: grant.expires_at,
    }))
}

/// `GET /api/v1/keys/{id}/activity` → `[ActivityEntry]`, newest first.
#[utoipa::path(
    get,
    path = "/api/v1/keys/{id}/activity",
    operation_id = "keyActivity",
    summary = "Recent writes, shells and refusals of an API key",
    tag = "keys",
    security(("bearer" = []), ("cookie" = [])),
    params(("id" = i64, Path, description = "API key id")),
    responses(
        (status = 200, description = "Activity entries, newest first", body = Vec<ActivityEntry>),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 404, description = "No such API key", body = ErrorResponse),
    ),
)]
pub async fn key_activity(
    State(state): State<AppState>,
    _user: AuthUser,
    id: Result<Path<i64>, PathRejection>,
) -> Result<Json<Vec<ActivityEntry>>, ApiError> {
    let id = known_id(id)?;
    let entries = activity::list(&state.db, id)
        .await?
        .ok_or(ApiError::KEY_NOT_FOUND)?;
    Ok(Json(entries))
}
