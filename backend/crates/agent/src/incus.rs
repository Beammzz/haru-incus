//! The local Incus API over its unix socket: plain request forwarding for
//! `incus.request`, the server version for `hello`, and the event stream.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::Bytes;
use hyper::{Method, Request, header};
use hyper_util::client::legacy::Client;
use hyperlocal::{UnixClientExt, UnixConnector};
use protocol::{AgentMsg, RpcError};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::backoff;

pub const DEFAULT_SOCKET: &str = "/var/lib/incus/unix.socket";
/// A forwarded request must finish within this.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest Incus reply body forwarded; bigger transfers need a stream.
pub const MAX_BODY: usize = 4 * 1024 * 1024;
/// Connecting to the event stream (socket + WebSocket handshake) must finish within this.
pub const EVENTS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const EVENTS_PATH: &str = "/1.0/events?type=lifecycle,operation";

/// A client for the Incus socket at `socket`.
pub struct Incus {
    socket: PathBuf,
    client: Client<UnixConnector, Full<Bytes>>,
}

#[derive(Deserialize)]
struct RequestArgs {
    method: String,
    path: String,
    #[serde(default)]
    body: Option<Value>,
    /// Give a successful reply as a string, whatever it holds.
    #[serde(default)]
    text: bool,
}

fn err(code: &str, message: impl Into<String>) -> RpcError {
    RpcError {
        code: code.to_owned(),
        message: message.into(),
    }
}

/// Whether `path` is under the Incus `/1.0` API: the part before `?` is
/// `/1.0` or starts with `/1.0/`, has no empty, `.` or `..` segment (also
/// after percent-decoding) and no percent-encoded `/`.
fn valid_path(path: &str) -> bool {
    let p = path.split_once('?').map_or(path, |(p, _)| p);
    if p != "/1.0" && !p.starts_with("/1.0/") {
        return false;
    }
    if p.to_ascii_lowercase().contains("%2f") {
        return false;
    }
    let segments_ok = p[1..]
        .split('/')
        .all(|seg| percent_decode(seg).is_some_and(|d| !d.is_empty() && d != b"." && d != b".."));
    // hyperlocal builds the URI with a panicking parse: check it first.
    segments_ok
        && format!("unix://localhost:0{path}")
            .parse::<hyper::Uri>()
            .is_ok()
}

/// Percent-decode `s`; `None` on a malformed escape.
fn percent_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(out)
}

/// Why a forwarded request failed.
enum SendError {
    /// The reply body is over `MAX_BODY`.
    TooLarge,
    /// The reply body is neither JSON nor UTF-8 text.
    BadBody,
    Unavailable(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for SendError {
    fn from(e: E) -> Self {
        SendError::Unavailable(e.into())
    }
}

impl Incus {
    pub fn new(socket: impl Into<PathBuf>) -> Incus {
        Incus {
            socket: socket.into(),
            client: Client::unix(),
        }
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// `incus.request {method, path, body, text}` → `{status, body}`, where
    /// `body` is the parsed JSON reply, or a string if it isn't JSON. With
    /// `text` a reply under status 400 is always a string, invalid UTF-8
    /// replaced: a console log can start in the middle of a character, or be
    /// one line of JSON.
    pub async fn handle_request(&self, args: Value) -> Result<Value, RpcError> {
        let args: RequestArgs = serde_json::from_value(args)
            .map_err(|e| err("bad_args", format!("incus.request: {e}")))?;
        let method = match args.method.as_str() {
            "GET" => Method::GET,
            "POST" => Method::POST,
            "PUT" => Method::PUT,
            "PATCH" => Method::PATCH,
            "DELETE" => Method::DELETE,
            other => return Err(err("bad_args", format!("method {other:?} not allowed"))),
        };
        if !valid_path(&args.path) {
            return Err(err("bad_path", "path must be under /1.0"));
        }
        let (status, body) = tokio::time::timeout(
            REQUEST_TIMEOUT,
            self.send(method, &args.path, args.body, args.text),
        )
        .await
        .map_err(|_| err("timeout", "Incus did not answer within 30 s"))?
        .map_err(|e| match e {
            SendError::TooLarge => err(
                "too_large",
                format!("the Incus reply is over {MAX_BODY} bytes"),
            ),
            SendError::BadBody => err("bad_body", "the Incus reply is not UTF-8 text"),
            SendError::Unavailable(e) => err("incus_unavailable", format!("{e:#}")),
        })?;
        Ok(json!({ "status": status, "body": body }))
    }

    /// The Incus server version from `GET /1.0`.
    pub async fn server_version(&self) -> anyhow::Result<String> {
        let (status, body) = tokio::time::timeout(
            Duration::from_secs(5),
            self.send(Method::GET, "/1.0", None, false),
        )
        .await?
        .map_err(|e| match e {
            SendError::Unavailable(e) => e,
            _ => anyhow::anyhow!("GET /1.0 has an unusable body"),
        })?;
        anyhow::ensure!(status == 200, "GET /1.0 answered {status}");
        body["metadata"]["environment"]["server_version"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| anyhow::anyhow!("GET /1.0 has no server_version"))
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        text: bool,
    ) -> Result<(u16, Value), SendError> {
        let uri: hyper::Uri = hyperlocal::Uri::new(&self.socket, path).into();
        let mut req = Request::builder().method(method).uri(uri);
        let bytes = match body {
            Some(v) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Bytes::from(serde_json::to_vec(&v)?)
            }
            None => Bytes::new(),
        };
        let res = self.client.request(req.body(Full::new(bytes))?).await?;
        let status = res.status().as_u16();
        let bytes = match Limited::new(res.into_body(), MAX_BODY).collect().await {
            Ok(b) => b.to_bytes(),
            Err(e) if e.downcast_ref::<LengthLimitError>().is_some() => {
                return Err(SendError::TooLarge);
            }
            Err(e) => return Err(SendError::Unavailable(anyhow::anyhow!(e))),
        };
        if text && status < 400 {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            return Ok((status, Value::String(text)));
        }
        let body = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(_) => {
                Value::String(String::from_utf8(bytes.to_vec()).map_err(|_| SendError::BadBody)?)
            }
        };
        Ok((status, body))
    }

    /// Forward Incus lifecycle and operation events to `tx` as
    /// `AgentMsg::Event`, reconnecting with backoff, until `tx` closes.
    /// Events are dropped when `tx` is full: never buffered.
    pub async fn forward_events(&self, tx: mpsc::Sender<AgentMsg>) {
        let mut attempt = 0;
        loop {
            match self.events_once(&tx, &mut attempt).await {
                Ok(()) => tracing::info!("Incus event stream closed"),
                Err(e) => tracing::warn!("Incus event stream: {e:#}"),
            }
            if tx.is_closed() {
                return;
            }
            tokio::time::sleep(backoff::delay(attempt)).await;
            attempt = attempt.saturating_add(1);
        }
    }

    async fn events_once(
        &self,
        tx: &mpsc::Sender<AgentMsg>,
        attempt: &mut u32,
    ) -> anyhow::Result<()> {
        let connect = async {
            let stream = UnixStream::connect(&self.socket).await?;
            let url = format!("ws://localhost{EVENTS_PATH}");
            anyhow::Ok(tokio_tungstenite::client_async(url, stream).await?.0)
        };
        let mut ws = tokio::time::timeout(EVENTS_CONNECT_TIMEOUT, connect)
            .await
            .map_err(|_| anyhow::anyhow!("connecting timed out"))??;
        tracing::info!("subscribed to Incus events");
        *attempt = 0;
        while let Some(msg) = ws.next().await {
            let text = match msg? {
                Message::Text(t) => t,
                Message::Close(_) => break,
                _ => continue,
            };
            let data: Value = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("Incus event is not JSON: {e}");
                    continue;
                }
            };
            match tx.try_send(AgentMsg::Event { data }) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => {
                    tracing::debug!("hub link busy, dropping an Incus event");
                }
                Err(mpsc::error::TrySendError::Closed(_)) => return Ok(()),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_must_be_under_1_0() {
        for ok in [
            "/1.0",
            "/1.0/instances",
            "/1.0?recursion=1",
            "/1.0/instances/c1/files?path=/etc/../x",
            "/1.0/instances/c%31",
            "/1.0/a.b/..c",
        ] {
            assert!(valid_path(ok), "{ok}");
        }
        for bad in [
            "",
            "/",
            "1.0",
            "/1.0evil",
            "/2.0/x",
            "/1.0/a b",
            "http://x/1.0",
            "/1.0/",
            "/1.0/../internal/sql",
            "/1.0/./instances",
            "/1.0/instances/..",
            "/1.0/%2e%2e/internal",
            "/1.0/%2E./internal",
            "/1.0/.%2e",
            "/1.0//x",
            "/1.0/instances//c1",
            "/1.0/instances%2fc1",
            "/1.0/instances%2Fc1",
            "/1.0/bad%zz",
            "/1.0/bad%2",
        ] {
            assert!(!valid_path(bad), "{bad}");
        }
    }
}
