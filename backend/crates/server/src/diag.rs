//! Diagnostics for testing a reverse proxy in front of the hub: request
//! headers as the hub sees them and a WebSocket echo with optional pings.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::rejection::QueryRejection;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{HeaderMap, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use serde::{Deserialize, Serialize};
use tokio::time::{Instant, interval_at};
use utoipa::{IntoParams, ToSchema};

use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::auth::guard::{Guard, SessionGuard, app_query, app_socket, guarded};
use crate::error::{ApiError, ErrorResponse};

const DIAG_PAGE: &str = include_str!("../assets/diag.html");

/// Longest ping interval accepted, in seconds.
const MAX_PING_SECS: u64 = 3600;

/// Largest message or frame the echo accepts; a longer one closes the socket.
const MAX_ECHO_BYTES: usize = 1024 * 1024;

/// The routes are only added when `Config::diag` is on, and all of them need
/// a signed-in session.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/diag", get(page))
        .route("/api/v1/diag/headers", get(headers))
        .route("/api/v1/diag/echo", get(echo))
}

/// The diagnostics page for testing a reverse proxy.
#[utoipa::path(
    get,
    path = "/diag",
    operation_id = "diagPage",
    summary = "Diagnostics page",
    tag = "diag",
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 200, description = "An HTML page", content_type = "text/html", body = String),
        (status = 401, description = "Not signed in", body = ErrorResponse),
    ),
)]
async fn page(_user: AuthUser) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            // Its script and style are in the page.
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'self' 'unsafe-inline'; frame-ancestors 'none'",
            ),
        ],
        Html(DIAG_PAGE),
    )
        .into_response()
}

/// What `GET /api/v1/diag/headers` returns.
#[derive(Serialize, ToSchema)]
pub struct HeadersResponse {
    /// The TCP peer, `ip:port`.
    peer: String,
    /// Header name (lowercase) to value; credential headers are `<redacted>`.
    headers: BTreeMap<String, String>,
}

/// Headers that carry credentials; their values are never echoed.
const REDACTED: [header::HeaderName; 3] = [
    header::COOKIE,
    header::AUTHORIZATION,
    header::PROXY_AUTHORIZATION,
];

/// The TCP peer and every request header. Repeated headers are joined with `, `.
/// Credential headers show as `<redacted>`.
#[utoipa::path(
    get,
    path = "/api/v1/diag/headers",
    operation_id = "diagHeaders",
    summary = "Request headers as the hub sees them",
    tag = "diag",
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 200, description = "The TCP peer and the request headers", body = HeadersResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
    ),
)]
async fn headers(
    _user: AuthUser,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Json<HeadersResponse> {
    let mut out = BTreeMap::new();
    for name in headers.keys() {
        if REDACTED.contains(name) {
            out.insert(name.as_str().to_owned(), "<redacted>".to_owned());
            continue;
        }
        let joined = headers
            .get_all(name)
            .iter()
            .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
            .collect::<Vec<_>>()
            .join(", ");
        out.insert(name.as_str().to_owned(), joined);
    }
    Json(HeadersResponse {
        peer: peer.to_string(),
        headers: out,
    })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct EchoQuery {
    /// Seconds between WebSocket pings; 0 or absent means no pings.
    #[serde(default)]
    ping: u64,
}

#[utoipa::path(
    get,
    path = "/api/v1/diag/echo",
    operation_id = "diagEcho",
    summary = "WebSocket echo with optional pings",
    tag = "diag",
    params(EchoQuery),
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 101, description = "A WebSocket that echoes every text and binary frame (up to 1 MiB)"),
        (status = 400, description = "Not a WebSocket upgrade, or a bad query", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie without the right Origin", body = ErrorResponse),
    ),
)]
async fn echo(
    State(state): State<AppState>,
    _user: AuthUser,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    query: Result<Query<EchoQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let ws = app_socket(&headers, ws)?;
    let q = app_query(query)?;
    let guard = Guard::Session(SessionGuard::new(&state, &headers)?);
    let ping = Duration::from_secs(q.ping.min(MAX_PING_SECS));
    Ok(ws
        .max_message_size(MAX_ECHO_BYTES)
        .max_frame_size(MAX_ECHO_BYTES)
        .on_upgrade(move |socket| {
            guarded(socket, guard, async move |socket| {
                echo_loop(socket, ping).await
            })
        }))
}

/// Echo every text and binary frame; send a ping every `ping` unless it is zero.
async fn echo_loop(socket: &mut WebSocket, ping: Duration) {
    let mut ticker = (!ping.is_zero()).then(|| interval_at(Instant::now() + ping, ping));
    loop {
        let tick = async {
            match ticker.as_mut() {
                Some(t) => {
                    t.tick().await;
                }
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            _ = tick => {
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    return;
                }
            }
            frame = socket.recv() => match frame {
                Some(Ok(msg @ (Message::Text(_) | Message::Binary(_)))) => {
                    if socket.send(msg).await.is_err() {
                        return;
                    }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                // Pongs are answered by the library; pings need no echo.
                Some(Ok(_)) => {}
            },
        }
    }
}
