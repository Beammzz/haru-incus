//! The local Incus API over its unix socket: plain request forwarding for
//! `incus.request`, the server version for `hello`, its WebSockets, and the
//! event stream.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::Bytes;
use hyper::upgrade::Upgraded;
use hyper::{Method, Request, header};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioIo;
use hyperlocal::{UnixClientExt, UnixConnector};
use protocol::{AgentMsg, RpcError};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use crate::backoff;

pub const DEFAULT_SOCKET: &str = "/var/lib/incus/unix.socket";
/// A forwarded request must finish within this.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest Incus reply body forwarded; bigger transfers need a stream.
pub const MAX_BODY: usize = 4 * 1024 * 1024;
/// Connecting a WebSocket (socket + handshake) must finish within this.
pub const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Where Incus keeps `<instance>/console.log`, and `<project>_<instance>/…` of
/// a project other than `default`.
pub const DEFAULT_LOG_DIR: &str = "/var/log/incus";
/// Only the end of a longer console log file is read. More than the hub shows,
/// so that it can tell that the start is missing.
pub const MAX_CONSOLE_LOG: usize = 512 * 1024;
const DEFAULT_PROJECT: &str = "default";
const EVENTS_PATH: &str = "/1.0/events?type=lifecycle,operation&all-projects=true";

/// A client for the Incus socket at `socket`.
pub struct Incus {
    socket: PathBuf,
    log_dir: PathBuf,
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
    /// Sent as `If-Match`: the `etag` of a read, to refuse the write if the
    /// thing has changed since.
    #[serde(default)]
    if_match: Option<String>,
}

pub(crate) fn err(code: &str, message: impl Into<String>) -> RpcError {
    RpcError {
        code: code.to_owned(),
        message: message.into(),
    }
}

/// The arguments of a stream.
pub(crate) fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, RpcError> {
    serde_json::from_value(args).map_err(|e| err("bad_args", e.to_string()))
}

/// Where Incus takes all the rest of the path as one name, which can have `/`.
const IMAGE_ALIAS: &str = "/1.0/images/aliases/";

/// Whether `path` is under the Incus `/1.0` API: the part before `?` is
/// `/1.0` or starts with `/1.0/`, has no empty, `.` or `..` segment (also
/// after percent-decoding) and no percent-encoded `/`, except in the one
/// segment after [`IMAGE_ALIAS`].
fn valid_path(path: &str) -> bool {
    let p = path.split_once('?').map_or(path, |(p, _)| p);
    if p != "/1.0" && !p.starts_with("/1.0/") {
        return false;
    }
    let alias = p
        .strip_prefix(IMAGE_ALIAS)
        .is_some_and(|name| !name.contains('/'));
    if !alias && p.to_ascii_lowercase().contains("%2f") {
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

/// The project and instance in `/1.0/instances/{name}/console?project=…`, for a
/// plain name and no other query. The caller has checked [`valid_path`].
fn console_instance(path: &str) -> Option<(String, String)> {
    let (path, project) = match path.split_once('?') {
        Some((path, query)) => (path, percent_decode(query.strip_prefix("project=")?)?),
        None => (path, DEFAULT_PROJECT.into()),
    };
    let project = String::from_utf8(project).ok()?;
    let name = path
        .strip_prefix("/1.0/instances/")?
        .strip_suffix("/console")?;
    let ok = plain_name(name) && project_name(&project) && !project.contains('&');
    ok.then(|| (project, name.to_owned()))
}

/// Whether a project can have this name, which then is one part of a path.
fn project_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(|c: char| c == '/' || c.is_control())
}

/// `/1.0/instances/{name}/{action}` in the project, which is `default` if it
/// isn't given. An error if there can be no such instance.
pub(crate) fn instance_path(
    project: Option<&str>,
    name: &str,
    action: &str,
) -> Result<String, RpcError> {
    if !plain_name(name) {
        return Err(err("bad_args", "bad instance name"));
    }
    let project = project.unwrap_or(DEFAULT_PROJECT);
    if !project_name(project) {
        return Err(err("bad_args", "bad project name"));
    }
    let query = match project {
        DEFAULT_PROJECT => String::new(),
        project => format!("?project={}", segment(project)),
    };
    Ok(format!("/1.0/instances/{name}/{action}{query}"))
}

/// `name` as one segment of a path.
pub(crate) fn segment(name: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
    name.bytes().fold(String::new(), |mut path, b| {
        if plain(b) {
            path.push(b.into());
        } else {
            path.push_str(&format!("%{b:02X}"));
        }
        path
    })
}

/// Whether `name` has only what instance names and operation ids are made of,
/// so that it can go into a path as it is.
pub(crate) fn plain_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
    !name.is_empty() && name.chars().all(plain)
}

/// The last `max` bytes of `file`.
async fn read_end(file: &Path, max: usize) -> std::io::Result<Vec<u8>> {
    let mut f = tokio::fs::File::open(file).await?;
    let start = f.metadata().await?.len().saturating_sub(max as u64);
    f.seek(SeekFrom::Start(start)).await?;
    let mut end = Vec::new();
    f.take(max as u64).read_to_end(&mut end).await?;
    Ok(end)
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

/// Open a WebSocket at `path` on the Incus socket `socket`.
pub(crate) async fn websocket(
    socket: &Path,
    path: &str,
) -> anyhow::Result<WebSocketStream<UnixStream>> {
    let connect = async {
        let stream = UnixStream::connect(socket).await?;
        let url = format!("ws://localhost{path}");
        anyhow::Ok(tokio_tungstenite::client_async(url, stream).await?.0)
    };
    tokio::time::timeout(WS_CONNECT_TIMEOUT, connect)
        .await
        .map_err(|_| anyhow::anyhow!("connecting timed out"))?
}

impl Incus {
    pub fn new(socket: impl Into<PathBuf>) -> Incus {
        Incus {
            socket: socket.into(),
            log_dir: DEFAULT_LOG_DIR.into(),
            client: Client::unix(),
        }
    }

    /// Read console logs under `dir` instead of [`DEFAULT_LOG_DIR`].
    pub fn with_log_dir(mut self, dir: impl Into<PathBuf>) -> Incus {
        self.log_dir = dir.into();
        self
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// `incus.request {method, path, body, text, if_match}` →
    /// `{status, body, etag?}`, where `etag` is Incus's `ETag`, if it sent one,
    /// and `body` is the parsed JSON reply, or a string if it isn't JSON. With
    /// `text` a reply under status 400 is always a string, invalid UTF-8
    /// replaced: a console log can start in the middle of a character, or be
    /// one line of JSON. A container's console log is read from its file, see
    /// [`Incus::container_log`].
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
        let console = (args.text && method == Method::GET)
            .then(|| console_instance(&args.path))
            .flatten();
        let reply = async {
            if let Some((project, name)) = console
                && let Some((status, body)) = self.container_log(&project, &name).await?
            {
                return Ok((status, body, None));
            }
            let if_match = args.if_match.as_deref();
            self.exchange(method, &args.path, args.body, args.text, if_match)
                .await
        };
        let (status, body, etag) = tokio::time::timeout(REQUEST_TIMEOUT, reply)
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
        let mut reply = json!({ "status": status, "body": body });
        if let Some(etag) = etag {
            reply["etag"] = etag.into();
        }
        Ok(reply)
    }

    /// The console log of the container `name` of `project`, read from Incus's log file:
    /// asking Incus for a running container's console hands the log out once
    /// and empties it. An error reply about the instance is given as is.
    /// `None` if Incus must be asked: a VM (its file lacks what wasn't read
    /// yet), or no such file.
    async fn container_log(
        &self,
        project: &str,
        name: &str,
    ) -> Result<Option<(u16, Value)>, SendError> {
        let (query, folder) = match project {
            DEFAULT_PROJECT => (String::new(), name.to_owned()),
            _ => (
                format!("?project={}", segment(project)),
                format!("{project}_{name}"),
            ),
        };
        let path = format!("/1.0/instances/{name}{query}");
        let (status, info) = self.send(Method::GET, &path, None, false).await?;
        if status >= 400 {
            return Ok(Some((status, info)));
        }
        if info["metadata"]["type"] != "container" {
            return Ok(None);
        }
        let file = self.log_dir.join(folder).join("console.log");
        match read_end(&file, MAX_CONSOLE_LOG).await {
            Ok(log) => {
                let text = String::from_utf8_lossy(&log).into_owned();
                Ok(Some((200, Value::String(text))))
            }
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!("{}: {e}", file.display());
                }
                Ok(None)
            }
        }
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

    /// One request for the agent itself. A reply with an error status is `Ok`.
    pub(crate) async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<(u16, Value), RpcError> {
        tokio::time::timeout(REQUEST_TIMEOUT, self.send(method, path, body, false))
            .await
            .map_err(|_| err("incus_unavailable", "Incus did not answer within 30 s"))?
            .map_err(|e| match e {
                SendError::Unavailable(e) => err("incus_unavailable", format!("{e:#}")),
                SendError::TooLarge | SendError::BadBody => {
                    err("incus_error", "Incus gave an unusable reply")
                }
            })
    }

    /// Open a WebSocket at `path` (with its query) on the Incus socket.
    pub async fn websocket(&self, path: &str) -> anyhow::Result<WebSocketStream<UnixStream>> {
        websocket(&self.socket, path).await
    }

    /// Turn a request at `path` into a connection that speaks `protocol`.
    pub(crate) async fn upgrade(
        &self,
        path: &str,
        protocol: &str,
    ) -> Result<TokioIo<Upgraded>, RpcError> {
        let unavailable = |e: anyhow::Error| err("incus_unavailable", format!("{e:#}"));
        let connect = async {
            let stream = UnixStream::connect(&self.socket).await?;
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
            tokio::spawn(connection.with_upgrades());
            let request = Request::builder()
                .uri(path)
                .header(header::HOST, "localhost")
                .header(header::CONNECTION, "Upgrade")
                .header(header::UPGRADE, protocol)
                .body(Full::<Bytes>::default())?;
            anyhow::Ok(sender.send_request(request).await?)
        };
        let reply = tokio::time::timeout(REQUEST_TIMEOUT, connect)
            .await
            .map_err(|_| err("incus_unavailable", "Incus did not answer within 30 s"))?
            .map_err(unavailable)?;
        if reply.status() == hyper::StatusCode::SWITCHING_PROTOCOLS {
            let upgraded = hyper::upgrade::on(reply).await;
            return upgraded
                .map(TokioIo::new)
                .map_err(|e| unavailable(e.into()));
        }
        let status = reply.status().as_u16();
        let body = Limited::new(reply.into_body(), MAX_BODY).collect().await;
        let body = body.map(|b| b.to_bytes()).unwrap_or_default();
        let body = serde_json::from_slice(&body).unwrap_or_default();
        Err(crate::exec::refusal(status, &body))
    }

    /// [`Incus::exchange`] for a request without versions.
    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        text: bool,
    ) -> Result<(u16, Value), SendError> {
        let (status, body, _) = self.exchange(method, path, body, text, None).await?;
        Ok((status, body))
    }

    /// One request: its status, body and `ETag`.
    async fn exchange(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        text: bool,
        if_match: Option<&str>,
    ) -> Result<(u16, Value, Option<String>), SendError> {
        let uri: hyper::Uri = hyperlocal::Uri::new(&self.socket, path).into();
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(version) = if_match {
            req = req.header(header::IF_MATCH, version);
        }
        let bytes = match body {
            Some(v) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Bytes::from(serde_json::to_vec(&v)?)
            }
            None => Bytes::new(),
        };
        let res = self.client.request(req.body(Full::new(bytes))?).await?;
        let status = res.status().as_u16();
        let etag = res.headers().get(header::ETAG);
        let etag = etag.and_then(|v| v.to_str().ok()).map(str::to_owned);
        let bytes = match Limited::new(res.into_body(), MAX_BODY).collect().await {
            Ok(b) => b.to_bytes(),
            Err(e) if e.downcast_ref::<LengthLimitError>().is_some() => {
                return Err(SendError::TooLarge);
            }
            Err(e) => return Err(SendError::Unavailable(anyhow::anyhow!(e))),
        };
        if text && status < 400 {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            return Ok((status, Value::String(text), etag));
        }
        let body = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(_) => {
                Value::String(String::from_utf8(bytes.to_vec()).map_err(|_| SendError::BadBody)?)
            }
        };
        Ok((status, body, etag))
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
        let mut ws = self.websocket(EVENTS_PATH).await?;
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
    fn console_paths_name_the_instance() {
        for (path, project) in [
            ("/1.0/instances/web-1/console", "default"),
            ("/1.0/instances/web-1/console?project=my%20x", "my x"),
        ] {
            let found = console_instance(path);
            assert_eq!(found, Some((project.into(), "web-1".into())), "{path}");
        }
        for other in [
            "/1.0/instances/web-1",
            "/1.0/instances/web-1/console?project=",
            "/1.0/instances/web-1/console?project=a%2Fb",
            "/1.0/instances/web-1/console?project=x&type=log",
            "/1.0/instances/web-1/console?type=log",
            "/1.0/instances/a/b/console",
            "/1.0/instances/%2e%2e/console",
            "/1.0/instances//console",
        ] {
            assert_eq!(console_instance(other), None, "{other}");
        }
    }

    #[test]
    fn a_name_is_one_segment() {
        assert_eq!(segment("my pool/é?%"), "my%20pool%2F%C3%A9%3F%25");
        assert_eq!(segment("a-b_c.d~1"), "a-b_c.d~1");
    }

    /// An image alias can have `/`. Incus takes all after `aliases/` as the
    /// name, so there it can't lead elsewhere.
    #[test]
    fn an_image_alias_may_have_an_encoded_slash() {
        for ok in [
            "/1.0/images/aliases/debian%2F12",
            "/1.0/images/aliases/a%2F..%2Fb?project=media",
            "/1.0/images/aliases/a%2f%2fb",
        ] {
            assert!(valid_path(ok), "{ok}");
        }
        for bad in [
            "/1.0/images/aliases%2Fdebian",
            "/1.0/images%2Faliases/debian",
            "/1.0/images/aliases/a/b%2Fc",
            "/1.0/images/aliases/%2e%2e",
            "/1.0/images/aliases/debian%2F%zz",
            "/1.0/images/a%2Fb",
            "/1.0/instances/a%2Fb",
        ] {
            assert!(!valid_path(bad), "{bad}");
        }
    }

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
