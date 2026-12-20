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
/// failure, whichever part failed and including a malformed body, is the same
/// `401 bad_credentials` and counts once against the limits.
async fn login(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<LoginRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let now = state.clock.now();
    let attempt = state
        .limiter
        .begin_login(client(&state, peer, &headers), now)
        .ok_or(ApiError::RATE_LIMITED)?;
    let Ok(Json(req)) = body else {
        return Err(ApiError::BAD_CREDENTIALS);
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

    state.limiter.login_succeeded(attempt, now);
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

/// `204` and the session is gone. The cookie is cleared also when the answer
/// is `401` (already expired or unknown), so the browser drops it.
async fn logout(
    State(state): State<AppState>,
    user: Result<AuthUser, ApiError>,
) -> Result<Response, ApiError> {
    let clear = [(
        header::SET_COOKIE,
        header_value(format!(
            "{COOKIE}=; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=0"
        ))?,
    )];
    match user {
        Ok(user) => {
            session::delete(&state.db, user.session_id).await?;
            Ok((StatusCode::NO_CONTENT, clear).into_response())
        }
        Err(e) if e.code == ApiError::UNAUTHORIZED.code => Ok((clear, e).into_response()),
        Err(e) => Err(e),
    }
}

async fn me(State(state): State<AppState>, user: AuthUser) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({
        "user": user_json(&state, user.user_id).await?,
        "fresh": user.fresh,
    })))
}

/// A new TOTP code makes the session fresh for 10 minutes. Failures (bad,
/// reused or malformed) are `401 bad_credentials` and count against the
/// session's own budget, so a stolen session cannot guess codes and a login
/// flood from elsewhere cannot stop the owner going fresh.
async fn reauth(
    State(state): State<AppState>,
    user: AuthUser,
    body: Result<Json<ReauthRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let now = state.clock.now();
    let attempt = state
        .limiter
        .begin_reauth(user.session_id, now)
        .ok_or(ApiError::RATE_LIMITED)?;
    let Ok(Json(req)) = body else {
        return Err(ApiError::BAD_CREDENTIALS);
    };
    if !check_totp(&state.db, user.user_id, &req.totp, now).await? {
        return Err(ApiError::BAD_CREDENTIALS);
    }
    state.limiter.reauth_succeeded(attempt);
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
