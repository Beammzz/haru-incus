//! One agent link after the upgrade: `hello` first, then requests out and
//! replies back, streams, pushes from the agent (`event`, `stats`) and hub pings.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket, close_code};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use protocol::{AgentMsg, Hello, PROTOCOL_VERSION, RpcError, is_compatible};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, MissedTickBehavior, timeout};

use crate::agents::registry::Attached;
use crate::agents::streams::{Queued, Streams};
use crate::app::AppState;
use crate::auth::session::unix;

/// The host has no live link, or it dropped while the call was waiting.
pub const HOST_OFFLINE: &str = "host_offline";
/// No reply within the call's timeout.
pub const TIMEOUT: &str = "timeout";
/// The link's outbound queue is full.
pub const BUSY: &str = "busy";
/// The request would not fit in one WebSocket message.
pub const TOO_LARGE: &str = "too_large";

/// A host is `offline` this long after the last message from its agent.
pub const OFFLINE_AFTER: Duration = Duration::from_secs(30);
/// Messages waiting to go out on one link; a call when it is full is `busy`.
pub const OUTBOX: usize = 256;
/// Largest WebSocket message and frame the hub accepts from an agent (agent
/// bodies are capped at 4 MiB, but arrive JSON-wrapped).
pub const MAX_MESSAGE: usize = 16 << 20;
/// A send to the agent stuck this long drops the link.
const SEND_TIMEOUT: Duration = OFFLINE_AFTER;
/// Time allowed for sending the Close frame.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Timing of the link handshake and keep-alive.
#[derive(Debug, Clone, Copy)]
pub struct LinkTiming {
    /// `hello` must be the first message, within this of the upgrade.
    pub hello_timeout: Duration,
    /// The hub pings this often, well inside the agent's 45 s silence limit.
    pub ping_every: Duration,
}

impl Default for LinkTiming {
    fn default() -> Self {
        Self {
            hello_timeout: Duration::from_secs(10),
            ping_every: Duration::from_secs(15),
        }
    }
}

pub fn error(code: &str, message: impl Into<String>) -> RpcError {
    RpcError {
        code: code.to_owned(),
        message: message.into(),
    }
}

pub fn host_offline() -> RpcError {
    error(HOST_OFFLINE, "the host's agent is not connected")
}

type Reply = Result<Value, RpcError>;

/// Calls waiting for their `res` on one link.
#[derive(Debug, Default)]
pub struct Pending {
    inner: Mutex<PendingInner>,
}

#[derive(Debug, Default)]
struct PendingInner {
    /// Set when the link is gone: nothing new is accepted.
    closed: bool,
    calls: HashMap<u64, oneshot::Sender<Reply>>,
}

impl Pending {
    /// Wait for the reply to `id`, or `None` if the link is already gone.
    pub fn register(&self, id: u64) -> Option<oneshot::Receiver<Reply>> {
        let mut inner = self.inner.lock().unwrap();
        if inner.closed {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        inner.calls.insert(id, tx);
        Some(rx)
    }

    /// Hand `reply` to the call waiting for `id`, if any (it may have timed out).
    pub fn resolve(&self, id: u64, reply: Reply) {
        if let Some(tx) = self.inner.lock().unwrap().calls.remove(&id) {
            let _ = tx.send(reply);
        }
    }

    /// Forget `id` (the caller stopped waiting).
    pub fn cancel(&self, id: u64) {
        self.inner.lock().unwrap().calls.remove(&id);
    }

    /// The link is gone: fail every waiting call with `host_offline` now.
    pub fn fail_all(&self) {
        let calls = {
            let mut inner = self.inner.lock().unwrap();
            inner.closed = true;
            std::mem::take(&mut inner.calls)
        };
        for tx in calls.into_values() {
            let _ = tx.send(Err(host_offline()));
        }
    }
}

type Sink = SplitSink<WebSocket, Message>;
type Stream = SplitStream<WebSocket>;

/// Serve one upgraded agent link for `host_id` (pinned to `fingerprint`)
/// until it drops, is replaced by a newer link, goes silent or the host is
/// removed.
pub async fn run_link(state: AppState, host_id: String, fingerprint: String, socket: WebSocket) {
    let registry = state.registry.clone();
    let timing = registry.timing();
    let (mut sink, mut stream) = socket.split();

    let hello = match timeout(timing.hello_timeout, first_hello(&mut stream)).await {
        Ok(Some(hello)) => hello,
        _ => return close(&mut sink, close_code::POLICY, "expected hello first").await,
    };
    if !is_compatible(PROTOCOL_VERSION, hello.protocol_version) {
        let message = format!(
            "agent protocol version {} is not supported; this hub speaks {} and accepts {} or one older",
            hello.protocol_version, PROTOCOL_VERSION, PROTOCOL_VERSION
        );
        tracing::warn!("agent for host {host_id}: {message}");
        registry.set_error(&host_id, message);
        return close(
            &mut sink,
            close_code::POLICY,
            "unsupported protocol version",
        )
        .await;
    }
    // The host may have been removed (or re-pinned) since the upgrade.
    let recorded =
        sqlx::query("UPDATE hosts SET last_hello = ? WHERE id = ? AND agent_fingerprint = ?")
            .bind(unix(state.clock.now()))
            .bind(&host_id)
            .bind(&fingerprint)
            .execute(&state.db)
            .await;
    if !matches!(recorded, Ok(r) if r.rows_affected() == 1) {
        return close(&mut sink, close_code::POLICY, "host removed").await;
    }
    let Some(attached) = registry.attach(&host_id, hello) else {
        return close(&mut sink, close_code::POLICY, "host removed").await;
    };
    let Attached {
        conn,
        outbox,
        stream_outbox,
        pending,
        streams,
    } = attached;

    let read = read_agent(&state, &host_id, conn, &pending, &streams, &mut stream);
    let write = write_agent(
        &mut sink,
        &streams,
        outbox,
        stream_outbox,
        timing.ping_every,
    );
    // Side by side: if both ends stopped reading while a send waits, big
    // transfers in both directions would block each other until one gives up.
    tokio::select! {
        () = read => {}
        () = write => {}
    }
    pending.fail_all();
    streams.fail_all();
    registry.detach(&host_id, conn);
    close(&mut sink, close_code::NORMAL, "").await;
}

/// Take in what the agent sends, until it closes or the link fails. Never
/// waits for anything else.
async fn read_agent(
    state: &AppState,
    host_id: &str,
    conn: u64,
    pending: &Pending,
    streams: &Streams,
    stream: &mut Stream,
) {
    while let Some(Ok(frame)) = stream.next().await {
        state.registry.touch(host_id, conn);
        match frame {
            Message::Text(text) => {
                handle(state, host_id, conn, pending, streams, text.as_str());
            }
            Message::Binary(frame) => match protocol::frame::decode(&frame) {
                Ok((id, bytes)) => streams.data(id, bytes),
                Err(e) => tracing::warn!("agent for host {host_id}: unreadable frame: {e}"),
            },
            Message::Close(_) => return,
            // Pings are answered by axum.
            _ => {}
        }
    }
}

/// Send pings and everything queued, until a send fails or the registry drops
/// this link (replaced, removed or silent), which ends `outbox`.
async fn write_agent(
    sink: &mut Sink,
    streams: &Streams,
    mut outbox: mpsc::Receiver<Message>,
    mut stream_outbox: mpsc::UnboundedReceiver<Queued>,
    ping_every: Duration,
) {
    const STREAM_FLUSH_BATCH: usize = 4;
    let mut ping = tokio::time::interval_at(Instant::now() + ping_every, ping_every);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        // Not biased: no queue can keep the others waiting.
        tokio::select! {
            out = outbox.recv() => {
                let Some(msg) = out else { return };
                if send(sink, msg).await.is_err() {
                    return;
                }
            }
            Some(queued) = stream_outbox.recv() => {
                let Some((first, first_place)) = streams.to_send(queued) else { continue };
                let mut places = Vec::with_capacity(STREAM_FLUSH_BATCH);
                places.push(first_place);
                let mut batch = Vec::with_capacity(STREAM_FLUSH_BATCH);
                batch.push(first);
                while batch.len() < STREAM_FLUSH_BATCH {
                    match stream_outbox.try_recv() {
                        Ok(next) => {
                            if let Some((msg, place)) = streams.to_send(next) {
                                batch.push(msg);
                                places.push(place);
                            }
                        }
                        Err(_) => break,
                    }
                }
                if send_batch(sink, batch).await.is_err() {
                    return;
                }
                // The places are free again after the flush.
                drop(places);
            }
            _ = ping.tick() => {
                if send(sink, Message::Ping(Bytes::new())).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// Wait for the first data message; `Some` only if it is a `hello`.
async fn first_hello(stream: &mut Stream) -> Option<Hello> {
    loop {
        match stream.next().await? {
            Ok(Message::Ping(_) | Message::Pong(_)) => continue,
            Ok(Message::Text(text)) => {
                return match serde_json::from_str(text.as_str()) {
                    Ok(AgentMsg::Hello(hello)) => Some(hello),
                    _ => None,
                };
            }
            _ => return None,
        }
    }
}

fn handle(
    state: &AppState,
    host_id: &str,
    conn: u64,
    pending: &Pending,
    streams: &Streams,
    text: &str,
) {
    let registry = &state.registry;
    match serde_json::from_str::<AgentMsg>(text) {
        Ok(AgentMsg::Res {
            id,
            ok,
            data,
            error: err,
        }) => {
            let reply = if ok {
                Ok(data.unwrap_or(Value::Null))
            } else {
                Err(err.unwrap_or_else(|| error("agent_error", "the agent gave no error")))
            };
            pending.resolve(id, reply);
        }
        Ok(AgentMsg::Event { data }) => registry.incus_event(host_id, conn, data),
        Ok(AgentMsg::Stats { data }) => registry.host_stats(host_id, conn, data),
        Ok(AgentMsg::StreamOpened { stream_id }) => streams.opened(stream_id),
        Ok(AgentMsg::StreamClose {
            stream_id,
            code,
            error,
        }) => streams.closed(stream_id, code, error),
        // A second hello changes nothing.
        Ok(AgentMsg::Hello(_)) => {}
        Err(e) => tracing::warn!("agent for host {host_id}: unreadable message: {e}"),
    }
}

async fn send(sink: &mut Sink, msg: Message) -> anyhow::Result<()> {
    timeout(SEND_TIMEOUT, sink.send(msg))
        .await
        .map_err(|_| anyhow::anyhow!("send timed out"))??;
    Ok(())
}

async fn send_batch(sink: &mut Sink, msgs: Vec<Message>) -> anyhow::Result<()> {
    timeout(SEND_TIMEOUT, async {
        for msg in msgs {
            sink.feed(msg).await?;
        }
        sink.flush().await
    })
    .await
    .map_err(|_| anyhow::anyhow!("send timed out"))??;
    Ok(())
}

/// Send a Close frame and flush. The socket is then dropped without a TLS
/// close_notify (axum gives no access to the upgraded TLS stream); the agent
/// treats EOF after a Close as a normal end.
async fn close(sink: &mut Sink, code: u16, reason: &str) {
    let frame = CloseFrame {
        code,
        reason: reason.into(),
    };
    let _ = timeout(CLOSE_TIMEOUT, async {
        // Fails if the agent closed first; closing the sink still flushes
        // the reply to its Close.
        let _ = sink.send(Message::Close(Some(frame))).await;
        let _ = sink.close().await;
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn pending_fail_all_fails_waiting_and_refuses_new_calls() {
        let pending = Pending::default();
        let rx = pending.register(1).unwrap();
        let done = pending.register(2).unwrap();
        pending.resolve(2, Ok(json!(2)));
        assert_eq!(done.await.unwrap().unwrap(), json!(2));
        pending.fail_all();
        assert_eq!(rx.await.unwrap().unwrap_err().code, HOST_OFFLINE);
        assert!(pending.register(3).is_none());
    }
}
