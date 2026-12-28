//! Typed access to a host's Incus over the agent's `incus.request` op. A
//! path without a project is about `default`: see [`Project::path`].
//!
//! [`Project::path`]: crate::projects::Project::path

use std::fmt;
use std::time::Duration;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use protocol::RpcError;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, timeout_at};

use crate::agents::registry::Registry;
use crate::error::ApiError;
use crate::oci::steps::is_lost;

/// Hub-side wait for one `incus.request`; a little over the agent's own 30 s,
/// so the agent's `timeout` error wins the race.
const CALL_TIMEOUT: Duration = Duration::from_secs(35);
/// `wait?timeout=` for one poll of an operation, in seconds.
const WAIT_SECS: u32 = 30;
/// Polls before a job gives up on an operation (about an hour).
const MAX_POLLS: u32 = 120;
/// About how long an operation is followed: every poll, to its end.
pub const FOLLOWS_FOR: Duration = Duration::from_secs((WAIT_SECS * MAX_POLLS) as u64);
/// The message of [`wait`] when it gives up: Incus may still finish.
pub const GAVE_UP: &str = "gave up waiting for the operation";
/// Between two looks of [`follow`] while the host can't be reached.
const LOST_PAUSE: Duration = Duration::from_secs(1);

/// The `code` of an error that is Incus's own reply, not the link's or agent's.
pub const INCUS_ERROR: &str = "incus_error";
/// The `code` when the host's agent can't do what a request needs.
pub const AGENT_TOO_OLD: &str = "agent_too_old";

/// What [`segment`] leaves as it is.
const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// `name` as one segment of a path. For every name that didn't pass a check of
/// its own, such as one that Incus gave.
pub fn segment(name: &str) -> String {
    utf8_percent_encode(name, UNRESERVED).to_string()
}

/// What went wrong: the registry's or agent's error as is (`host_offline`,
/// `timeout`, `incus_unavailable`, ...), or `incus_error` carrying Incus's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncusError {
    pub code: String,
    pub message: String,
    /// The HTTP status of an error reply from Incus itself.
    pub http: Option<u16>,
}

impl IncusError {
    pub fn incus(message: impl Into<String>) -> Self {
        Self {
            code: INCUS_ERROR.to_owned(),
            message: message.into(),
            http: None,
        }
    }
}

impl From<RpcError> for IncusError {
    fn from(e: RpcError) -> Self {
        Self {
            code: e.code,
            message: e.message,
            http: None,
        }
    }
}

impl fmt::Display for IncusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for IncusError {}

/// `GET path`: the reply's `metadata`.
pub async fn get(reg: &Registry, host: &str, path: &str) -> Result<Value, IncusError> {
    send(reg, host, "GET", path, None).await
}

/// Send a request and unwrap Incus's `{type, metadata}`: a sync reply gives its
/// `metadata`; an async one gives the operation's path as a JSON string
/// (`"/1.0/operations/<id>"`, see [`wait`]). A `type: error` reply or an HTTP
/// status of 400 or more is an `incus_error` with Incus's `error` text.
pub async fn send(
    reg: &Registry,
    host: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Result<Value, IncusError> {
    let (metadata, _) = request(reg, host, method, path, body, None).await?;
    Ok(metadata)
}

/// [`send`], for a version if `if_match` is given, with the reply's `etag`.
async fn request(
    reg: &Registry,
    host: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
    if_match: Option<&str>,
) -> Result<(Value, Option<String>), IncusError> {
    let mut args = json!({"method": method, "path": path, "body": body});
    if let Some(version) = if_match {
        args["if_match"] = version.into();
    }
    let reply = reg.call(host, "incus.request", args, CALL_TIMEOUT).await?;
    let etag = reply["etag"].as_str().map(str::to_owned);
    Ok((unwrap_reply(&reply)?, etag))
}

/// What was read, and which version of it.
#[derive(Debug)]
pub struct Tagged {
    pub value: Value,
    pub etag: String,
}

/// [`get`] with the version, to write back with [`put_tagged`]. An agent that
/// doesn't give it is `agent_too_old`: it wouldn't send it back either.
pub async fn get_tagged(reg: &Registry, host: &str, path: &str) -> Result<Tagged, IncusError> {
    let (value, etag) = request(reg, host, "GET", path, None, None).await?;
    let etag = etag.ok_or_else(|| IncusError {
        code: AGENT_TOO_OLD.to_owned(),
        message: ApiError::AGENT_OUTDATED.message.into_owned(),
        http: None,
    })?;
    Ok(Tagged { value, etag })
}

/// `PUT path`, only if it is still the version `etag` (else `http` is 412), and
/// wait for the operation.
pub async fn put_tagged(
    reg: &Registry,
    host: &str,
    path: &str,
    body: Value,
    etag: &str,
) -> Result<(), IncusError> {
    let (reply, _) = request(reg, host, "PUT", path, Some(body), Some(etag)).await?;
    match reply {
        Value::String(operation) => wait(reg, host, &operation).await,
        _ => Ok(()),
    }
}

/// [`send`], then [`wait`] if Incus started an operation (and give null).
pub async fn call(
    reg: &Registry,
    host: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Result<Value, IncusError> {
    match send(reg, host, method, path, body).await? {
        Value::String(operation) => {
            wait(reg, host, &operation).await?;
            Ok(Value::Null)
        }
        metadata => Ok(metadata),
    }
}

/// `GET path` for an endpoint that answers plain text (a console log).
pub async fn get_text(reg: &Registry, host: &str, path: &str) -> Result<String, IncusError> {
    let args = json!({"method": "GET", "path": path, "text": true});
    let reply = reg.call(host, "incus.request", args, CALL_TIMEOUT).await?;
    if reply["status"].as_u64().unwrap_or(0) >= 400 {
        unwrap_reply(&reply)?;
    }
    Ok(match &reply["body"] {
        Value::String(text) => text.clone(),
        // An agent older than `text` parsed a log that happens to be JSON.
        Value::Null => String::new(),
        other => other.to_string(),
    })
}

fn unwrap_reply(reply: &Value) -> Result<Value, IncusError> {
    let status = reply["status"].as_u64().unwrap_or(0);
    let body = &reply["body"];
    if body["type"] == "error" || status >= 400 {
        let message = body["error"]
            .as_str()
            .filter(|m| !m.is_empty())
            .map(str::to_owned)
            .or_else(|| body.as_str().map(|s| s.trim().to_owned()))
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| format!("Incus answered HTTP {status}"));
        return Err(IncusError {
            http: u16::try_from(status).ok(),
            ..IncusError::incus(message)
        });
    }
    match body["type"].as_str() {
        Some("async") => match body["operation"].as_str() {
            Some(op) => Ok(Value::String(op.to_owned())),
            None => Err(IncusError::incus("async reply without an operation")),
        },
        Some("sync") => Ok(body["metadata"].clone()),
        _ => Err(IncusError::incus("unexpected reply from Incus")),
    }
}

/// Wait for the operation at `operation` (as returned by [`send`]) to end, with
/// repeated `wait?timeout=30` polls. A failed or cancelled operation is an
/// `incus_error` with its message.
pub async fn wait(reg: &Registry, host: &str, operation: &str) -> Result<(), IncusError> {
    wait_for(reg, host, operation).await.map(drop)
}

/// [`wait`], and give the record of the operation that ended.
pub async fn wait_for(reg: &Registry, host: &str, operation: &str) -> Result<Value, IncusError> {
    let path = format!("{operation}/wait?timeout={WAIT_SECS}");
    for _ in 0..MAX_POLLS {
        match get(reg, host, &path).await {
            Ok(op) => match op["status_code"].as_u64().unwrap_or(0) {
                200 => return Ok(op),
                // 100 created, 103 running, 104 pending; 109 cancelling.
                100 | 103 | 104 | 109 | 0 => {}
                code => {
                    let err = op["err"].as_str().filter(|e| !e.is_empty());
                    return Err(IncusError::incus(match (err, code) {
                        (Some(e), _) => e.to_owned(),
                        (None, 401) => "the operation was cancelled".to_owned(),
                        (None, _) => format!("the operation ended with status {code}"),
                    }));
                }
            },
            // The agent gave up at its own 30 s: poll again.
            Err(e) if e.code == "timeout" => {}
            Err(e) => return Err(e),
        }
    }
    Err(IncusError::incus(GAVE_UP))
}

/// [`wait`], but a lost link is waited out, within the same hour or so: Incus
/// goes on with the operation, so a job that holds the instance for it must not
/// end and let go.
pub async fn follow(reg: &Registry, host: &str, operation: &str) -> Result<(), IncusError> {
    let deadline = Instant::now() + FOLLOWS_FOR;
    loop {
        let waited = timeout_at(deadline, wait(reg, host, operation)).await;
        match waited.unwrap_or_else(|_| Err(IncusError::incus(GAVE_UP))) {
            Err(e) if is_lost(&e) && Instant::now() < deadline => sleep(LOST_PAUSE).await,
            result => return result,
        }
    }
}

/// How a [`send_and_follow`] didn't succeed.
#[derive(Debug)]
pub enum NotDone {
    /// Incus says that it failed, so what was done before it can be put back.
    Failed(IncusError),
    /// Nothing says how it ended: it may be done, or still to come.
    Unknown(IncusError),
}

/// [`follow`], and tell a failed operation from one whose end isn't known.
pub async fn follow_end(reg: &Registry, host: &str, operation: &str) -> Result<(), NotDone> {
    follow(reg, host, operation).await.map_err(|e| {
        // Only the end of the operation says that it failed: not an error reply
        // to a look at it, nor giving up on it.
        let ended = e.code == INCUS_ERROR && e.http.is_none() && e.message != GAVE_UP;
        match ended {
            true => NotDone::Failed(e),
            false => NotDone::Unknown(e),
        }
    })
}

/// [`send`], then [`follow`] the operation if Incus starts one.
pub async fn send_and_follow(
    reg: &Registry,
    host: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Result<(), NotDone> {
    match send(reg, host, method, path, body).await {
        Ok(Value::String(operation)) => follow_end(reg, host, &operation).await,
        Ok(_) => Ok(()),
        Err(e) if e.http.is_some() && !is_lost(&e) => Err(NotDone::Failed(e)),
        Err(e) => Err(NotDone::Unknown(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u64, body: Value) -> Value {
        json!({"status": status, "body": body})
    }

    #[test]
    fn sync_gives_metadata_and_async_the_operation_path() {
        let sync = reply(200, json!({"type": "sync", "metadata": [1, 2]}));
        assert_eq!(unwrap_reply(&sync).unwrap(), json!([1, 2]));
        let op = reply(
            202,
            json!({"type": "async", "operation": "/1.0/operations/abc", "metadata": {}}),
        );
        assert_eq!(unwrap_reply(&op).unwrap(), json!("/1.0/operations/abc"));
    }

    #[test]
    fn errors_carry_incuss_text() {
        let e = unwrap_reply(&reply(
            404,
            json!({"type": "error", "error": "Instance not found", "error_code": 404}),
        ))
        .unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("incus_error", "Instance not found")
        );
        // A status of 400 or more counts even without the envelope.
        let e = unwrap_reply(&reply(502, json!("bad gateway\n"))).unwrap_err();
        assert_eq!(e.message, "bad gateway");
        let e = unwrap_reply(&reply(500, json!(null))).unwrap_err();
        assert_eq!(e.message, "Incus answered HTTP 500");
    }
}
