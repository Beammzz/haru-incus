//! Extractors that require a signed-in session.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, header};
use url::Url;

use crate::app::AppState;
use crate::auth::session;
use crate::error::ApiError;

/// Name of the web session cookie. `__Host-` makes browsers insist on
/// `Secure`, `Path=/` and no `Domain`.
pub const COOKIE: &str = "__Host-session";
/// Header that cookie-authenticated writes must carry (`X-Incus-UI: 1`). A
/// cross-site form or plain `fetch` cannot add it without a CORS preflight,
/// which the hub never allows.
pub const CSRF_HEADER: &str = "x-incus-ui";

/// A signed-in request, from `Authorization: Bearer <token>` (Android) or the
/// `__Host-session` cookie (web). When an `Authorization` header is present
/// the cookie is ignored. Cookie writes (anything but GET, HEAD, OPTIONS)
/// without `X-Incus-UI: 1` are refused with `403 csrf`; bearer requests need
/// no header. A cookie request of any method (WebSocket upgrades are GETs)
/// whose `Origin` is present and not `public_origin` is also `403 csrf`. No
/// or a bad or expired token gives `401 unauthorized`.
#[derive(Debug, Clone, Copy)]
pub struct AuthUser {
    pub user_id: i64,
    pub session_id: i64,
    /// A TOTP code was given in the last 10 minutes.
    pub fresh: bool,
}

/// An `AuthUser` whose session is fresh, else `403 reauth_required`.
#[derive(Debug, Clone, Copy)]
pub struct FreshAuthUser(pub AuthUser);

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let (token, from_cookie) = token(&parts.headers)?;
        if !from_cookie && token.starts_with(crate::keys::store::TOKEN_PREFIX) {
            // Authenticate first so an unknown, off, or expired key is 401 unauthorized
            // (and rate-limited keys get 429); only a live key gets 403 key_forbidden.
            crate::keys::extract::authenticate_key(parts, state, token, None, true).await?;
            return Err(ApiError::KEY_FORBIDDEN);
        }
        if from_cookie && !origin_ok(&parts.headers, &state.config.public_origin) {
            return Err(ApiError::CSRF);
        }
        let safe = matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS);
        if from_cookie && !safe && !has_csrf_header(&parts.headers) {
            return Err(ApiError::CSRF);
        }
        let s = session::lookup(&state.db, token, state.clock.now())
            .await?
            .ok_or(ApiError::UNAUTHORIZED)?;
        Ok(AuthUser {
            user_id: s.user_id,
            session_id: s.id,
            fresh: s.fresh,
        })
    }
}

impl FromRequestParts<AppState> for FreshAuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let user = AuthUser::from_request_parts(parts, state).await?;
        if !user.fresh {
            return Err(ApiError::REAUTH_REQUIRED);
        }
        Ok(FreshAuthUser(user))
    }
}

/// The session token and whether it came from the cookie.
pub(crate) fn token(headers: &HeaderMap) -> Result<(&str, bool), ApiError> {
    if let Some(value) = headers.get(header::AUTHORIZATION) {
        let value = value.to_str().map_err(|_| ApiError::UNAUTHORIZED)?;
        let (scheme, token) = value.split_once(' ').ok_or(ApiError::UNAUTHORIZED)?;
        if !scheme.eq_ignore_ascii_case("bearer") || token.trim().is_empty() {
            return Err(ApiError::UNAUTHORIZED);
        }
        return Ok((token.trim(), false));
    }
    let token = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value)
        .ok_or(ApiError::UNAUTHORIZED)?;
    Ok((token, true))
}

fn has_csrf_header(headers: &HeaderMap) -> bool {
    headers
        .get(CSRF_HEADER)
        .is_some_and(|v| v.as_bytes() == b"1")
}

/// No `Origin`, or one with the scheme, host and port of `public_origin`.
fn origin_ok(headers: &HeaderMap, public_origin: &Url) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Some(origin) = origin.to_str().ok().and_then(|o| Url::parse(o).ok()) else {
        return false;
    };
    origin.scheme() == public_origin.scheme()
        && origin.host_str().is_some()
        && origin.host_str() == public_origin.host_str()
        && origin.port_or_known_default() == public_origin.port_or_known_default()
}
