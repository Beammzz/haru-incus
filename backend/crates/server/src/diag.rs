//! Diagnostics for testing a reverse proxy in front of the hub: request
//! headers as the hub sees them and a WebSocket echo with optional pings.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Query};
use axum::http::{HeaderMap, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use serde::{Deserialize, Serialize};
use tokio::time::{Instant, interval_at};
use utoipa::{IntoParams, ToSchema};

use crate::app::AppState;

const DIAG_PAGE: &str = include_str!("../assets/diag.html");

/// Longest ping interval accepted, in seconds.
const MAX_PING_SECS: u64 = 3600;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/diag", get(page))
        .route("/api/v1/diag/headers", get(headers))
        .route("/api/v1/diag/echo", get(echo))
}

/// The diagnostics page for testing a reverse proxy (no sign-in needed).
#[utoipa::path(
    get,
    path = "/diag",
    operation_id = "diagPage",
    summary = "Diagnostics page",
    tag = "diag",
    responses((status = 200, description = "An HTML page", content_type = "text/html", body = String)),
)]
async fn page() -> Response {
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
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
    responses((status = 200, description = "The TCP peer and the request headers", body = HeadersResponse)),
)]
async fn headers(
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
    responses((status = 101, description = "A WebSocket that echoes every text and binary frame")),
)]
async fn echo(ws: WebSocketUpgrade, Query(q): Query<EchoQuery>) -> Response {
    let ping = Duration::from_secs(q.ping.min(MAX_PING_SECS));
    ws.on_upgrade(move |socket| echo_loop(socket, ping))
}

/// Echo every text and binary frame; send a ping every `ping` unless it is zero.
async fn echo_loop(mut socket: WebSocket, ping: Duration) {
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
