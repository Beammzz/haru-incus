//! One `access` log event per request to the web listener, to study who is
//! probing it. Only these fields, ever: client IP, method, path, status,
//! latency, `User-Agent` and the API error code. No query string, no body, no
//! other header (cookies and tokens stay out of the log).

use std::net::SocketAddr;
use std::time::Instant;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::header;
use axum::middleware::Next;
use axum::response::Response;

use crate::app::AppState;
use crate::client_ip;
use crate::error::ErrorCode;
use crate::keys::activity::KeyUse;

/// Longest path or `User-Agent` written, in characters: the client chooses
/// them, and must not be able to fill the journal.
const MAX_TEXT: usize = 256;

/// At most [`MAX_TEXT`] characters of what a client sent.
pub fn cut(text: &str) -> &str {
    text.char_indices()
        .nth(MAX_TEXT)
        .map_or(text, |(end, _)| &text[..end])
}

/// Middleware over the whole router. Text from the client is recorded as `&str`
/// fields, which the formatter quotes and escapes, so it cannot forge a line.
pub async fn log(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let started = Instant::now();
    let ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|peer| {
            client_ip::resolve(peer.0.ip(), req.headers(), &state.config.trusted_proxies)
                .to_string()
        });
    let method = req.method().clone();
    let path = cut(req.uri().path()).to_owned();
    let user_agent = req
        .headers()
        .get(header::USER_AGENT)
        .map(|v| cut(&String::from_utf8_lossy(v.as_bytes())).to_owned());

    let res = next.run(req).await;

    let key = res.extensions().get::<KeyUse>().map(|k| k.id);

    // `event!` needs a constant level, hence the macro.
    macro_rules! access {
        ($level:ident) => {
            tracing::$level!(
                target: "access",
                ip = ip.as_deref(),
                method = cut(method.as_str()),
                path = path.as_str(),
                status = res.status().as_u16(),
                latency_ms = started.elapsed().as_millis() as u64,
                user_agent = user_agent.as_deref(),
                code = res.extensions().get::<ErrorCode>().map(|c| c.0),
                key,
            )
        };
    }
    // Liveness polling would drown everything else.
    if path == "/healthz" && res.status().is_success() {
        access!(debug);
    } else {
        access!(info);
    }
    res
}
