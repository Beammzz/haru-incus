//! `/api/v1/auth/*`: login, logout, current user and reauth.

use std::net::{IpAddr, SocketAddr};

use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::AppState;
use crate::auth::extract::{AuthUser, COOKIE};
use crate::auth::{check_totp, password, session};
use crate::client_ip;
use crate::error::ApiError;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/me", get(me))
        .route("/api/v1/auth/reauth", post(reauth))
}

#[derive(Deserialize)]
struct LoginRequest {
    username: String,
    password: String,
    totp: String,
}

#[derive(Deserialize)]
struct ReauthRequest {
    totp: String,
}

/// Order: rate limit (429 before any work), password, then TOTP. Every
/// failure, whichever part failed, is the same `401 bad_credentials` and
/// counts once against the limits; a malformed body counts too.
async fn login(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<LoginRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let now = state.clock.now();
    let attempt = state
        .limiter
        .begin(client(&state, peer, &headers), now)
        .ok_or(ApiError::RATE_LIMITED)?;
    let Ok(Json(req)) = body else {
        return Err(ApiError::BAD_REQUEST);
    };

    let user: Option<(i64, String)> =
        sqlx::query_as("SELECT id, password_hash FROM users WHERE username = ?")
            .bind(&req.username)
            .fetch_optional(&state.db)
            .await?;
    // An unknown user still costs one argon2 check, so timing does not tell.
    let (user_id, hash) = match user {
        Some((id, hash)) => (Some(id), hash),
        None => (None, password::DUMMY_HASH.to_owned()),
    };
    let pw = req.password;
    let password_ok = tokio::task::spawn_blocking(move || password::verify(&pw, &hash))
        .await
        .map_err(ApiError::internal)?;
    let Some(user_id) = user_id.filter(|_| password_ok) else {
        return Err(ApiError::BAD_CREDENTIALS);
    };
    if !check_totp(&state.db, user_id, &req.totp, now).await? {
        return Err(ApiError::BAD_CREDENTIALS);
    }

    state.limiter.succeeded(attempt);
    let token = session::create(&state.db, user_id, now).await?;
    let cookie = format!(
        "{COOKIE}={token}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age={}",
        session::ABSOLUTE.as_secs()
    );
    let body = json!({ "token": token, "user": user_json(&state, user_id).await? });
    Ok((
        [
            (header::SET_COOKIE, header_value(cookie)?),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        Json(body),
    )
        .into_response())
}

async fn logout(State(state): State<AppState>, user: AuthUser) -> Result<Response, ApiError> {
    session::delete(&state.db, user.session_id).await?;
    let cookie = format!("{COOKIE}=; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=0");
    Ok((
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, header_value(cookie)?)],
    )
        .into_response())
}

async fn me(State(state): State<AppState>, user: AuthUser) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({
        "user": user_json(&state, user.user_id).await?,
        "fresh": user.fresh,
    })))
}

/// A new TOTP code makes the session fresh for 10 minutes. Failures share the
/// login limits, so a stolen session cannot guess codes.
async fn reauth(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    user: AuthUser,
    body: Result<Json<ReauthRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let now = state.clock.now();
    let attempt = state
        .limiter
        .begin(client(&state, peer, &headers), now)
        .ok_or(ApiError::RATE_LIMITED)?;
    let Ok(Json(req)) = body else {
        return Err(ApiError::BAD_REQUEST);
    };
    if !check_totp(&state.db, user.user_id, &req.totp, now).await? {
        return Err(ApiError::BAD_CREDENTIALS);
    }
    state.limiter.succeeded(attempt);
    session::mark_fresh(&state.db, user.session_id, now).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn client(state: &AppState, peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
    client_ip::resolve(peer.ip(), headers, &state.config.trusted_proxies)
}

async fn user_json(state: &AppState, user_id: i64) -> Result<Value, ApiError> {
    let username: String = sqlx::query_scalar("SELECT username FROM users WHERE id = ?")
        .bind(user_id)
        .fetch_one(&state.db)
        .await?;
    Ok(json!({ "id": user_id, "username": username }))
}

fn header_value(s: String) -> Result<HeaderValue, ApiError> {
    HeaderValue::try_from(s).map_err(ApiError::internal)
}
