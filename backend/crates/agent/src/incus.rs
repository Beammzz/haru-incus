//! The local Incus API over its unix socket: plain request forwarding for
//! `incus.request`, the server version for `hello`, and the event stream.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use http_body_util::{BodyExt, Full};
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
}

fn err(code: &str, message: impl Into<String>) -> RpcError {
    RpcError {
        code: code.to_owned(),
        message: message.into(),
    }
}

/// Whether `path` is under the Incus `/1.0` API: `/1.0` itself, or followed
/// by `/` or `?`.
fn valid_path(path: &str) -> bool {
    path.strip_prefix("/1.0")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/') || rest.starts_with('?'))
        // hyperlocal builds the URI with a panicking parse: check it first.
        && format!("unix://localhost:0{path}").parse::<hyper::Uri>().is_ok()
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

    /// `incus.request {method, path, body}` → `{status, body}`, where `body`
    /// is the parsed JSON reply, or a string if it isn't JSON.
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
        let (status, body) =
            tokio::time::timeout(REQUEST_TIMEOUT, self.send(method, &args.path, args.body))
                .await
                .map_err(|_| err("timeout", "Incus did not answer within 30 s"))?
                .map_err(|e| err("incus_unavailable", format!("{e:#}")))?;
        Ok(json!({ "status": status, "body": body }))
    }

    /// The Incus server version from `GET /1.0`.
    pub async fn server_version(&self) -> anyhow::Result<String> {
        let (status, body) =
            tokio::time::timeout(Duration::from_secs(5), self.send(Method::GET, "/1.0", None))
                .await??;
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
    ) -> anyhow::Result<(u16, Value)> {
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
        let bytes = res.into_body().collect().await?.to_bytes();
        let body = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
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
        let stream = UnixStream::connect(&self.socket).await?;
        let (mut ws, _) =
            tokio_tungstenite::client_async(format!("ws://localhost{EVENTS_PATH}"), stream).await?;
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
        for ok in ["/1.0", "/1.0/", "/1.0/instances", "/1.0?recursion=1"] {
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
        ] {
            assert!(!valid_path(bad), "{bad}");
        }
    }
}
