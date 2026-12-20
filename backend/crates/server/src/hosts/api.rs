//! `/api/v1/hosts`: adding hosts.

use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use protocol::EnrollToken;
use serde::Deserialize;
use serde_json::json;

use crate::agents::enroll;
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::auth::session::unix;
use crate::error::ApiError;

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/hosts", post(create))
}

#[derive(Deserialize)]
struct CreateRequest {
    name: String,
}

/// 1 to 64 characters of letters, digits, `-`, `_` or `.`.
pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// `POST /api/v1/hosts {name}` → `201 {host_id, token, install_command}`.
/// The host is `pending` until its agent enrolls with the token (valid 1 h).
/// A bad name or body is `400 bad_request`, a taken name `409 conflict`.
async fn create(
    State(state): State<AppState>,
    _user: AuthUser,
    body: Result<Json<CreateRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(req)) = body else {
        return Err(ApiError::BAD_HOST_NAME);
    };
    if !valid_name(&req.name) {
        return Err(ApiError::BAD_HOST_NAME);
    }
    let now = state.clock.now();
    let host_id = enroll::random_b64(16)?;
    let mut tx = state.db.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO hosts (id, name, created_at) VALUES (?, ?, ?) ON CONFLICT (name) DO NOTHING",
    )
    .bind(&host_id)
    .bind(&req.name)
    .bind(unix(now))
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(ApiError::HOST_EXISTS);
    }
    let secret = enroll::issue_token(&mut tx, &host_id, now).await?;
    tx.commit().await?;

    let token = EnrollToken {
        hub_urls: state
            .config
            .agent_urls
            .iter()
            .map(|u| u.to_string())
            .collect(),
        hub_fingerprint: state.identity.fingerprint.clone(),
        host_id: host_id.clone(),
        secret,
    }
    .encode();
    let body = json!({
        "host_id": host_id,
        "install_command": format!("incus-ui-agent enroll {token}"),
        "token": token,
    });
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(body),
    )
        .into_response())
}
