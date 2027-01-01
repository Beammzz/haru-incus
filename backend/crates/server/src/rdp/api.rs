//! REST endpoints for minting quick-connect `.rdp` files and managing saved
//! revocable `.rdp` tokens. People only (`403 key_forbidden` for API keys).

use std::time::UNIX_EPOCH;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::extract::{self, AuthUser, FreshAuthUser};
use crate::auth::session;
use crate::error::{ApiError, ErrorResponse};
use crate::instances::target;
use crate::projects::{InProject, ProjectQuery};
use crate::rdp::store::{self, RdpTokenSummary, RevokeEvent};

const DEFAULT_RDP_PORT: u16 = 3389;
const MAX_LABEL_LEN: usize = 64;
const MAX_USERNAME_LEN: usize = 128;
const MAX_EXPIRY_DAYS: u32 = 3650;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/hosts/{host}/instances/{name}/rdp/connect",
            post(quick_connect),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/rdp/tokens",
            get(list_tokens).post(create_token),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/rdp/tokens/{id}",
            delete(delete_token),
        )
}

#[derive(Deserialize, ToSchema)]
pub struct QuickConnectRequest {
    /// Target TCP port inside the instance (default `3389`).
    #[serde(default)]
    pub port: Option<u16>,
    /// Optional username pre-filled in the `.rdp` file.
    #[serde(default)]
    pub username: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct QuickConnectResponse {
    pub rdp_file: String,
    pub filename: String,
    pub expires_at: i64,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateRdpTokenRequest {
    /// Label for this saved `.rdp` file (1–64 chars).
    pub label: String,
    /// Target TCP port inside the instance (default `3389`).
    #[serde(default)]
    pub port: Option<u16>,
    /// Optional username pre-filled in the `.rdp` file.
    #[serde(default)]
    pub username: Option<String>,
    /// Optional lifetime in days (1–3650); omitted means no expiry until revoked.
    #[serde(default)]
    pub expires_in_days: Option<u32>,
}

#[derive(Serialize, ToSchema)]
pub struct CreateRdpTokenResponse {
    pub token: RdpTokenSummary,
    pub rdp_file: String,
    pub filename: String,
}

fn unix_now(state: &AppState) -> i64 {
    state
        .clock
        .now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn gateway_host(state: &AppState) -> Result<String, ApiError> {
    let url = &state.config.public_origin;
    let host = url
        .host_str()
        .ok_or_else(|| ApiError::internal("public_origin has no host"))?;
    Ok(match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_owned(),
    })
}

fn validate_port(port: Option<u16>) -> Result<u16, ApiError> {
    let p = port.unwrap_or(DEFAULT_RDP_PORT);
    if p == 0 {
        return Err(ApiError::bad_request("port must be 1..=65535"));
    }
    Ok(p)
}

fn validate_username(username: &Option<String>) -> Result<(), ApiError> {
    if let Some(u) = username
        && (u.chars().count() > MAX_USERNAME_LEN || u.chars().any(|c| c.is_control()))
    {
        return Err(ApiError::bad_request(
            "username must be at most 128 printable characters",
        ));
    }
    Ok(())
}

fn no_store() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers
}

async fn check_known_host(state: &AppState, host: &str, name: &str) -> Result<(), ApiError> {
    if !target::valid_instance_name(name) {
        return Err(ApiError::BAD_INSTANCE_NAME);
    }
    let known: Option<(String,)> = sqlx::query_as("SELECT name FROM hosts WHERE id = ?")
        .bind(host)
        .fetch_optional(&state.db)
        .await?;
    if known.is_none() {
        return Err(ApiError::HOST_NOT_FOUND);
    }
    Ok(())
}

async fn probe_guest_rdp(
    state: &AppState,
    host: &str,
    project: &crate::projects::Project,
    name: &str,
    port: u16,
) -> Result<(), ApiError> {
    let mut args = serde_json::json!({
        "instance": name,
        "port": port,
    });
    if !project.is_default() {
        args["project"] = serde_json::json!(project.name());
    }
    state
        .registry
        .call(
            host,
            "tcp.probe_rdp",
            args,
            std::time::Duration::from_secs(15),
        )
        .await
        .map(|_| ())
        .map_err(|e| match e.code.as_str() {
            "not_found" => ApiError::not_found(e.message),
            "not_running" | "no_address" | "connect_failed" | "not_rdp" => {
                ApiError::conflict(e.message)
            }
            "unknown_op" => ApiError::AGENT_OUTDATED,
            "host_offline" => ApiError::HOST_OFFLINE,
            "timeout" => ApiError::HOST_TIMEOUT,
            _ => ApiError::agent_error(e.message),
        })
}

#[utoipa::path(
    post,
    tag = "rdp",
    path = "/api/v1/hosts/{host}/instances/{name}/rdp/connect",
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = QuickConnectRequest,
    responses(
        (status = 200, description = "Short-lived (5 min) .rdp file for RD Gateway", body = QuickConnectResponse),
        (status = 400, description = "Invalid port, username, or name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "API key or CSRF rejected", body = ErrorResponse),
        (status = 404, description = "Unknown host or instance", body = ErrorResponse),
        (status = 409, description = "Host offline, instance not running, port unreachable, or not speaking RDP", body = ErrorResponse),
    ),
    security(("cookie" = []), ("bearer" = []))
)]
pub async fn quick_connect(
    _user: AuthUser,
    State(state): State<AppState>,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    headers: HeaderMap,
    Json(req): Json<QuickConnectRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let session = session::token_hash(extract::token(&headers)?.0);
    let port = validate_port(req.port)?;
    validate_username(&req.username)?;
    target::check(&state, &host, &project, &name).await?;
    // Until the token is there, so that a rename or a move that revokes those of
    // this name doesn't miss it.
    let _guard = state.locks.write(&host, &project.key(&name))?;
    probe_guest_rdp(&state, &host, &project, &name, port).await?;

    let gw = gateway_host(&state)?;
    let now = unix_now(&state);
    let (raw_token, target_uuid, expires_at) = state.rdp.mint_quick(
        host,
        project.name().to_owned(),
        name.clone(),
        port,
        now,
        session,
    );
    let rdp_file =
        store::render_rdp_file(&gw, &target_uuid, port, &raw_token, req.username.as_deref());
    let filename = format!("{name}.rdp");
    Ok((
        no_store(),
        Json(QuickConnectResponse {
            rdp_file,
            filename,
            expires_at,
        }),
    ))
}

#[utoipa::path(
    get,
    tag = "rdp",
    path = "/api/v1/hosts/{host}/instances/{name}/rdp/tokens",
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    responses(
        (status = 200, description = "Saved RD Gateway tokens for this instance", body = Vec<RdpTokenSummary>),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "API key rejected", body = ErrorResponse),
        (status = 404, description = "Unknown host", body = ErrorResponse),
    ),
    security(("cookie" = []), ("bearer" = []))
)]
pub async fn list_tokens(
    _user: AuthUser,
    State(state): State<AppState>,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
) -> Result<Json<Vec<RdpTokenSummary>>, ApiError> {
    check_known_host(&state, &host, &name).await?;
    let list = store::list_tokens(&state.db, &host, project.name(), &name)
        .await
        .map_err(|e| ApiError::internal(format!("listing rdp tokens: {e}")))?;
    Ok(Json(list))
}

#[utoipa::path(
    post,
    tag = "rdp",
    path = "/api/v1/hosts/{host}/instances/{name}/rdp/tokens",
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = CreateRdpTokenRequest,
    responses(
        (status = 201, description = "Saved RD Gateway token created with its .rdp file", body = CreateRdpTokenResponse),
        (status = 400, description = "Invalid label, port, username, or expiry", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "A fresh TOTP is needed first (`reauth_required`), or API key or CSRF rejected", body = ErrorResponse),
        (status = 404, description = "Unknown host or instance", body = ErrorResponse),
        (status = 409, description = "Host offline, instance not running, port unreachable, or not speaking RDP", body = ErrorResponse),
    ),
    security(("cookie" = []), ("bearer" = []))
)]
pub async fn create_token(
    _user: FreshAuthUser,
    State(state): State<AppState>,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    Json(req): Json<CreateRdpTokenRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let label = req.label.trim();
    if label.is_empty()
        || label.chars().count() > MAX_LABEL_LEN
        || label.chars().any(|c| c.is_control())
    {
        return Err(ApiError::bad_request(
            "label must be 1 to 64 printable characters",
        ));
    }
    let port = validate_port(req.port)?;
    validate_username(&req.username)?;
    let now = unix_now(&state);
    let expires_at = match req.expires_in_days {
        None => None,
        Some(days) if (1..=MAX_EXPIRY_DAYS).contains(&days) => Some(now + i64::from(days) * 86_400),
        Some(_) => {
            return Err(ApiError::bad_request(
                "expires_in_days must be between 1 and 3650",
            ));
        }
    };

    target::check(&state, &host, &project, &name).await?;
    // Until the token is there, so that a rename or a move that revokes those of
    // this name doesn't miss it.
    let _guard = state.locks.write(&host, &project.key(&name))?;
    probe_guest_rdp(&state, &host, &project, &name, port).await?;
    let gw = gateway_host(&state)?;

    let (token, raw) = store::create_saved_token(
        &state.db,
        &host,
        project.name(),
        &name,
        port,
        label,
        now,
        expires_at,
    )
    .await
    .map_err(|e| ApiError::internal(format!("creating rdp token: {e}")))?;

    let rdp_file =
        store::render_rdp_file(&gw, &token.target_uuid, port, &raw, req.username.as_deref());
    let filename = format!("{name}.rdp");
    Ok((
        StatusCode::CREATED,
        no_store(),
        Json(CreateRdpTokenResponse {
            token,
            rdp_file,
            filename,
        }),
    ))
}

#[utoipa::path(
    delete,
    tag = "rdp",
    path = "/api/v1/hosts/{host}/instances/{name}/rdp/tokens/{id}",
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ("id" = i64, Path, description = "Token id"),
        ProjectQuery,
    ),
    responses(
        (status = 204, description = "Token revoked"),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "API key or CSRF rejected", body = ErrorResponse),
        (status = 404, description = "Unknown host or token", body = ErrorResponse),
    ),
    security(("cookie" = []), ("bearer" = []))
)]
pub async fn delete_token(
    _user: AuthUser,
    State(state): State<AppState>,
    Path((host, name, id)): Path<(String, String, i64)>,
    InProject(project): InProject,
) -> Result<StatusCode, ApiError> {
    check_known_host(&state, &host, &name).await?;
    let deleted = store::delete_token(&state.db, id, &host, project.name(), &name)
        .await
        .map_err(|e| ApiError::internal(format!("deleting rdp token: {e}")))?;
    if !deleted {
        return Err(ApiError::not_found("rdp token not found"));
    }
    state.rdp.notify_revoke(RevokeEvent::Token(id));
    Ok(StatusCode::NO_CONTENT)
}
