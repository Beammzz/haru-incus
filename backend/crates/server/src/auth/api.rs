//! `/api/v1/auth/*`: login, logout, current user and reauth.

use std::net::{IpAddr, SocketAddr};

use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::extract::{self, AuthUser, COOKIE};
use crate::auth::{check_totp, password, session};
use crate::client_ip;
use crate::error::{ApiError, ErrorResponse};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/me", get(me))
        .route("/api/v1/auth/reauth", post(reauth))
}

#[derive(Deserialize, ToSchema)]
pub struct LoginRequest {
    username: String,
    password: String,
    /// The 6-digit code from the authenticator app.
    totp: String,
    /// Ask for the session token in the response, for `Authorization: Bearer`
    /// (the Android app). Web clients leave it out and use the cookie only.
    #[serde(default)]
    bearer: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct ReauthRequest {
    /// A new 6-digit code (one that was not used before).
    totp: String,
}

#[derive(Serialize, ToSchema)]
pub struct User {
    pub id: i64,
    pub username: String,
}

#[derive(Serialize, ToSchema)]
pub struct LoginResponse {
    /// The session token, for `Authorization: Bearer`. Only present when the
    /// request had `"bearer": true`; the web app uses the `__Host-session`
    /// cookie that comes with every login and never sees the token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub user: User,
}

#[derive(Serialize, ToSchema)]
pub struct MeResponse {
    pub user: User,
    /// A TOTP code was given in the last 10 minutes.
    pub fresh: bool,
}

/// Order: rate limit (429 before any work), password, then TOTP. Every
/// failure, whichever part failed and including a malformed body, is the same
/// `401 bad_credentials` and counts once against the limits.
#[utoipa::path(
    post,
    path = "/api/v1/auth/login",
    operation_id = "login",
    summary = "Sign in",
    tag = "auth",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Signed in. Also sets the `__Host-session` cookie. The body has `token` only when the request asked for `bearer`.", body = LoginResponse),
        (status = 401, description = "Wrong username, password or code, or a malformed body (`bad_credentials`)", body = ErrorResponse),
        (status = 429, description = "Too many failed attempts (`rate_limited`)", body = ErrorResponse),
    ),
)]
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
    let body = LoginResponse {
        token: req.bearer.then_some(token),
        user: user_json(&state, user_id).await?,
    };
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
#[utoipa::path(
    post,
    path = "/api/v1/auth/logout",
    operation_id = "logout",
    summary = "Sign out",
    tag = "auth",
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 204, description = "The session is gone"),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
    ),
)]
async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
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
            let token_hash = session::token_hash(extract::token(&headers)?.0);
            // A task of its own: the client going away drops this handler,
            // and a deleted session must still be announced.
            tokio::spawn(async move {
                session::delete(&state.db, user.session_id).await?;
                // Its open sockets end now; `Err` only means there are none.
                let _ = state.ended_sessions.send(token_hash);
                anyhow::Ok(())
            })
            .await
            .map_err(ApiError::internal)??;
            Ok((StatusCode::NO_CONTENT, clear).into_response())
        }
        Err(e) if e.code == ApiError::UNAUTHORIZED.code => Ok((clear, e).into_response()),
        Err(e) => Err(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/auth/me",
    operation_id = "getMe",
    summary = "The signed-in user",
    tag = "auth",
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 200, description = "The signed-in user", body = MeResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
    ),
)]
async fn me(State(state): State<AppState>, user: AuthUser) -> Result<Json<MeResponse>, ApiError> {
    Ok(Json(MeResponse {
        user: user_json(&state, user.user_id).await?,
        fresh: user.fresh,
    }))
}

/// A new TOTP code makes the session fresh for 10 minutes. Failures (bad,
/// reused or malformed) are `401 bad_credentials` and count against the
/// session's own budget, so a stolen session cannot guess codes and a login
/// flood from elsewhere cannot stop the owner going fresh.
#[utoipa::path(
    post,
    path = "/api/v1/auth/reauth",
    operation_id = "reauth",
    summary = "Make the session fresh with a new TOTP code",
    tag = "auth",
    security(("bearer" = []), ("cookie" = [])),
    request_body = ReauthRequest,
    responses(
        (status = 204, description = "The session is fresh for 10 minutes"),
        (status = 401, description = "Bad, reused or malformed code (`bad_credentials`), or not signed in", body = ErrorResponse),
        (status = 429, description = "Too many failed attempts (`rate_limited`)", body = ErrorResponse),
    ),
)]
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

async fn user_json(state: &AppState, user_id: i64) -> Result<User, ApiError> {
    let username: String = sqlx::query_scalar("SELECT username FROM users WHERE id = ?")
        .bind(user_id)
        .fetch_one(&state.db)
        .await?;
    Ok(User {
        id: user_id,
        username,
    })
}

fn header_value(s: String) -> Result<HeaderValue, ApiError> {
    HeaderValue::try_from(s).map_err(ApiError::internal)
}
