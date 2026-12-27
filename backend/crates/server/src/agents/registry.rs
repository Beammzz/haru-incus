//! Live agent links and host status, in memory. Everything that talks to a
//! host goes through `Registry::call` or `Registry::open_stream`; everything
//! that follows hosts reads `Registry::subscribe`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::extract::ws::Message;
use protocol::{Hello, HubMsg, RpcError};
use serde_json::Value;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{broadcast, mpsc};

use crate::agents::rpc::{
    self, BUSY, HOST_OFFLINE, LinkTiming, MAX_MESSAGE, OFFLINE_AFTER, OUTBOX, Pending, TIMEOUT,
    TOO_LARGE, host_offline,
};
use crate::agents::streams::{AgentStream, Queued, Streams};
use crate::clock::Clock;
use crate::hosts::status::HostStatus;

/// Events for app clients. Lagging receivers miss events (`RecvError::Lagged`).
#[derive(Debug, Clone, PartialEq)]
pub enum HubEvent {
    HostStatus {
        host_id: String,
        status: HostStatus,
    },
    /// The host was deleted.
    HostRemoved {
        host_id: String,
    },
    /// An Incus event pushed by the host's agent, as is.
    IncusEvent {
        host_id: String,
        data: Value,
    },
    /// The agent's periodic `host.info` data.
    HostStats {
        host_id: String,
        data: Value,
    },
}

/// The host's agent speaks a protocol version without streams.
pub const AGENT_TOO_OLD: &str = "agent_too_old";
/// The first protocol version with streams.
const STREAMS_SINCE: u32 = 2;

/// Broadcast channel capacity.
const EVENTS: usize = 1024;

/// What the registry knows about a host it has seen a link for.
#[derive(Debug, Clone)]
pub struct HostView {
    pub status: HostStatus,
    /// When the agent last sent anything.
    pub last_seen: Option<SystemTime>,
    /// From the latest accepted link.
    pub hello: Option<Hello>,
    /// The latest `stats` push of this link, or of the last one.
    pub stats: Option<Value>,
}

/// A new link's handles, for `rpc::run_link`.
pub struct Attached {
    pub conn: u64,
    pub outbox: mpsc::Receiver<Message>,
    /// Frames of the streams, apart from the calls.
    pub stream_outbox: mpsc::UnboundedReceiver<Queued>,
    pub pending: Arc<Pending>,
    pub streams: Arc<Streams>,
}

struct Link {
    conn: u64,
    tx: mpsc::Sender<Message>,
    /// Keeps the queue open; the streams only hold it weakly.
    _stream_tx: mpsc::UnboundedSender<Queued>,
    pending: Arc<Pending>,
    streams: Arc<Streams>,
}

impl Link {
    /// Drop the link: its task sees the outbox end and closes the socket.
    /// Its calls and streams fail with `host_offline` now.
    fn close(self) {
        self.pending.fail_all();
        self.streams.fail_all();
    }
}

struct Entry {
    view: HostView,
    link: Option<Link>,
}

impl Entry {
    fn new() -> Self {
        Self {
            view: HostView {
                status: HostStatus::Pending,
                last_seen: None,
                hello: None,
                stats: None,
            },
            link: None,
        }
    }
}

#[derive(Default)]
struct Inner {
    hosts: HashMap<String, Entry>,
    /// Deleted hosts (ids are random and never reused): a link that passed
    /// the pin check just before the delete cannot attach afterwards.
    removed: HashSet<String>,
}

/// Why a call failed, and what that says about the request.
#[derive(Debug, Clone, PartialEq)]
pub struct CallFailure {
    pub error: RpcError,
    /// The request may have reached the agent, whose answer never came: it may
    /// or may not have been carried out. `false` means it was refused.
    pub unanswered: bool,
}

impl CallFailure {
    fn refused(error: RpcError) -> Self {
        Self {
            error,
            unanswered: false,
        }
    }

    fn unanswered(error: RpcError) -> Self {
        Self {
            error,
            unanswered: true,
        }
    }
}

pub struct Registry {
    clock: Arc<dyn Clock>,
    timing: LinkTiming,
    next_id: AtomicU64,
    next_conn: AtomicU64,
    inner: Mutex<Inner>,
    events: broadcast::Sender<HubEvent>,
}

impl Registry {
    pub fn new(clock: Arc<dyn Clock>, timing: LinkTiming) -> Self {
        Self {
            clock,
            timing,
            next_id: AtomicU64::new(1),
            next_conn: AtomicU64::new(1),
            inner: Mutex::default(),
            events: broadcast::channel(EVENTS).0,
        }
    }

    pub fn timing(&self) -> LinkTiming {
        self.timing
    }

    pub fn subscribe(&self) -> broadcast::Receiver<HubEvent> {
        self.events.subscribe()
    }

    /// What the registry knows about `host_id`; `None` if no link was ever seen
    /// since the hub started.
    pub fn host(&self, host_id: &str) -> Option<HostView> {
        let inner = self.inner.lock().unwrap();
        inner.hosts.get(host_id).map(|e| e.view.clone())
    }

    /// Snapshot of all hosts currently known to the registry.
    pub fn snapshot(&self) -> HashMap<String, HostView> {
        let inner = self.inner.lock().unwrap();
        inner
            .hosts
            .iter()
            .map(|(id, entry)| (id.clone(), entry.view.clone()))
            .collect()
    }

    /// Send `op` to the host's agent with an explicit RPC timeout.
    pub async fn call_timeout(
        &self,
        host_id: &str,
        op: &str,
        args: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        self.call(host_id, op, args, timeout).await
    }

    /// Send `op` to the host's agent and wait up to `timeout` for the reply.
    /// Errors: `host_offline` at once when there is no link (or it drops while
    /// waiting), `timeout`, `busy` when the link's queue is full, `too_large`
    /// for a request over the 16 MiB message limit, or the agent's own error.
    pub async fn call(
        &self,
        host_id: &str,
        op: &str,
        args: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        self.try_call(host_id, op, args, timeout)
            .await
            .map_err(|failure| failure.error)
    }

    /// [`Registry::call`] for requests that must not be repeated blindly: a
    /// failure also says whether the agent may have acted on the request.
    pub async fn try_call(
        &self,
        host_id: &str,
        op: &str,
        args: Value,
        timeout: Duration,
    ) -> Result<Value, CallFailure> {
        let refused = CallFailure::refused;
        let (tx, pending) = {
            let inner = self.inner.lock().unwrap();
            let link = inner
                .hosts
                .get(host_id)
                .and_then(|e| e.link.as_ref())
                .ok_or_else(|| refused(host_offline()))?;
            (link.tx.clone(), link.pending.clone())
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let reply = pending
            .register(id)
            .ok_or_else(|| refused(host_offline()))?;
        // Forget the call however this future ends (also when it is dropped).
        let _guard = CancelOnDrop {
            pending: &pending,
            id,
        };
        let req = HubMsg::Req {
            id,
            op: op.to_owned(),
            args,
        };
        let text = serde_json::to_string(&req).expect("requests serialize");
        if text.len() > MAX_MESSAGE {
            // The agent would drop the link over it.
            return Err(refused(rpc::error(TOO_LARGE, "the request is over 16 MiB")));
        }
        match tx.try_send(Message::text(text)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                return Err(refused(rpc::error(
                    BUSY,
                    "too many requests queued for this host",
                )));
            }
            Err(TrySendError::Closed(_)) => return Err(refused(host_offline())),
        }
        // Holding the sender would keep a dropped link's task alive.
        drop(tx);
        match tokio::time::timeout(timeout, reply).await {
            // Not from the agent: `Pending::fail_all` says so when the link drops.
            Ok(Ok(Err(e))) if e.code == HOST_OFFLINE => Err(CallFailure::unanswered(e)),
            Ok(Ok(result)) => result.map_err(refused),
            Ok(Err(_)) => Err(CallFailure::unanswered(host_offline())),
            Err(_) => Err(CallFailure::unanswered(rpc::error(
                TIMEOUT,
                format!("no reply from the agent within {} s", timeout.as_secs_f32()),
            ))),
        }
    }

    /// Open a stream of `kind` on the host's agent. Errors: `host_offline`,
    /// `busy` when too many wait to be opened, `agent_too_old` for an agent that
    /// doesn't know streams. What the agent says about it comes as events.
    pub fn open_stream(
        &self,
        host_id: &str,
        kind: &str,
        args: Value,
    ) -> Result<AgentStream, RpcError> {
        let streams = {
            let inner = self.inner.lock().unwrap();
            let entry = inner.hosts.get(host_id).ok_or_else(host_offline)?;
            let link = entry.link.as_ref().ok_or_else(host_offline)?;
            let version = entry.view.hello.as_ref().map_or(0, |h| h.protocol_version);
            if version < STREAMS_SINCE {
                return Err(rpc::error(
                    AGENT_TOO_OLD,
                    "this host's agent is too old for shells; update it",
                ));
            }
            link.streams.clone()
        };
        streams.open(kind, args)
    }

    /// A link for `host_id` said a compatible hello: make it the host's link,
    /// replacing (and closing) any older one. `None` if the host was removed.
    pub fn attach(&self, host_id: &str, hello: Hello) -> Option<Attached> {
        let mut inner = self.inner.lock().unwrap();
        if inner.removed.contains(host_id) {
            return None;
        }
        let conn = self.next_conn.fetch_add(1, Ordering::Relaxed);
        let (tx, outbox) = mpsc::channel(OUTBOX);
        let (stream_tx, stream_outbox) = mpsc::unbounded_channel();
        let pending = Arc::new(Pending::default());
        let streams = Streams::new(&stream_tx);
        let entry = inner
            .hosts
            .entry(host_id.to_owned())
            .or_insert_with(Entry::new);
        let new = Link {
            conn,
            tx,
            _stream_tx: stream_tx,
            pending: pending.clone(),
            streams: streams.clone(),
        };
        if let Some(old) = entry.link.replace(new) {
            old.close();
        }
        entry.view.hello = Some(hello);
        // Those of the link before may be days old.
        entry.view.stats = None;
        entry.view.last_seen = Some(self.clock.now());
        self.set_status(host_id, entry, HostStatus::Online);
        Some(Attached {
            conn,
            outbox,
            stream_outbox,
            pending,
            streams,
        })
    }

    /// Link `conn` of `host_id` ended. If it was still the host's link, the
    /// host is now offline; a replaced or dropped link changes nothing.
    pub fn detach(&self, host_id: &str, conn: u64) {
        let mut inner = self.inner.lock().unwrap();
        let Some(entry) = inner.hosts.get_mut(host_id) else {
            return;
        };
        if entry.link.as_ref().is_some_and(|l| l.conn == conn) {
            entry.link.take().expect("checked").close();
            self.go_offline(host_id, entry);
        }
    }

    /// The agent on link `conn` sent something.
    pub fn touch(&self, host_id: &str, conn: u64) {
        let now = self.clock.now();
        self.with_link(host_id, conn, |entry| entry.view.last_seen = Some(now));
    }

    /// Refresh cached system and kernel symlink targets in the host's `hello`
    /// without requiring the agent to reconnect. `None` fields leave the
    /// cached value unchanged.
    pub fn update_host_system(
        &self,
        host_id: &str,
        system: Option<String>,
        booted_kernel: Option<String>,
        current_kernel: Option<String>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(hello) = inner
            .hosts
            .get_mut(host_id)
            .and_then(|e| e.view.hello.as_mut())
        {
            if let Some(s) = system {
                hello.system = Some(s);
            }
            if let Some(bk) = booted_kernel {
                hello.booted_kernel = Some(bk);
            }
            if let Some(ck) = current_kernel {
                hello.current_kernel = Some(ck);
            }
        }
    }

    pub fn host_stats(&self, host_id: &str, conn: u64, data: Value) {
        self.with_link(host_id, conn, |entry| {
            entry.view.stats = Some(data.clone());
            let _ = self.events.send(HubEvent::HostStats {
                host_id: host_id.to_owned(),
                data,
            });
        });
    }

    pub fn incus_event(&self, host_id: &str, conn: u64, data: Value) {
        self.with_link(host_id, conn, |_| {
            let _ = self.events.send(HubEvent::IncusEvent {
                host_id: host_id.to_owned(),
                data,
            });
        });
    }

    /// An agent was refused (for example its protocol version). A host whose
    /// compatible link is still attached keeps its status: the refused one is
    /// just closed.
    pub fn set_error(&self, host_id: &str, message: String) {
        let mut inner = self.inner.lock().unwrap();
        if inner.removed.contains(host_id) {
            return;
        }
        let entry = inner
            .hosts
            .entry(host_id.to_owned())
            .or_insert_with(Entry::new);
        if entry.link.is_some() {
            return;
        }
        self.set_status(host_id, entry, HostStatus::Error { message });
    }

    /// Mark hosts offline whose agent sent nothing for `OFFLINE_AFTER`, and
    /// drop their links (the agent reconnects).
    pub fn sweep(&self) {
        let now = self.clock.now();
        let mut inner = self.inner.lock().unwrap();
        for (host_id, entry) in inner.hosts.iter_mut() {
            let silent = entry.view.last_seen.is_none_or(|seen| {
                now.duration_since(seen)
                    .is_ok_and(|quiet| quiet >= OFFLINE_AFTER)
            });
            if entry.link.is_some() && silent {
                entry.link.take().expect("checked").close();
                self.go_offline(host_id, entry);
            }
        }
    }

    /// The host was deleted: close its link and forget it.
    pub fn remove(&self, host_id: &str) {
        let mut inner = self.inner.lock().unwrap();
        inner.removed.insert(host_id.to_owned());
        if let Some(link) = inner.hosts.remove(host_id).and_then(|e| e.link) {
            link.close();
        }
        let _ = self.events.send(HubEvent::HostRemoved {
            host_id: host_id.to_owned(),
        });
    }

    /// Run `f` on the host's entry if `conn` is still its link.
    fn with_link(&self, host_id: &str, conn: u64, f: impl FnOnce(&mut Entry)) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(entry) = inner.hosts.get_mut(host_id)
            && entry.link.as_ref().is_some_and(|l| l.conn == conn)
        {
            f(entry);
        }
    }

    fn go_offline(&self, host_id: &str, entry: &mut Entry) {
        let last_seen = entry.view.last_seen.unwrap_or_else(|| self.clock.now());
        self.set_status(host_id, entry, HostStatus::Offline { last_seen });
    }

    /// Set the status and broadcast it if it changed. Called with the lock
    /// held, so events go out in the order of the changes.
    fn set_status(&self, host_id: &str, entry: &mut Entry, status: HostStatus) {
        if entry.view.status != status {
            entry.view.status = status.clone();
            let _ = self.events.send(HubEvent::HostStatus {
                host_id: host_id.to_owned(),
                status,
            });
        }
    }
}

struct CancelOnDrop<'a> {
    pending: &'a Pending,
    id: u64,
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        self.pending.cancel(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::SystemClock;

    fn hello() -> Hello {
        Hello {
            agent_version: "0.2.0".into(),
            protocol_version: protocol::PROTOCOL_VERSION,
            hostname: "homelab".into(),
            arch: "x86_64".into(),
            os: "NixOS".into(),
            kernel: "6.12.0".into(),
            incus_version: "6.20".into(),
            system: Some("/nix/store/old-system".into()),
            booted_kernel: Some("/nix/store/k-old".into()),
            current_kernel: Some("/nix/store/k-old".into()),
            update_enabled: true,
            allow_reboot: true,
            reboot_note: None,
            is_hub_host: false,
            projects: true,
        }
    }

    #[test]
    fn update_host_system_refreshes_cached_hello_without_reconnect() {
        let reg = Registry::new(Arc::new(SystemClock), LinkTiming::default());
        let _attached = reg.attach("h-1", hello()).unwrap();

        reg.update_host_system(
            "h-1",
            Some("/nix/store/new-system".into()),
            None,
            Some("/nix/store/k-new".into()),
        );
        // Unknown host is a no-op.
        reg.update_host_system("missing", Some("/nix/store/x".into()), None, None);

        let view = reg.host("h-1").unwrap();
        assert_eq!(view.status, HostStatus::Online);
        let h = view.hello.unwrap();
        assert_eq!(h.system.as_deref(), Some("/nix/store/new-system"));
        assert_eq!(h.booted_kernel.as_deref(), Some("/nix/store/k-old"));
        assert_eq!(h.current_kernel.as_deref(), Some("/nix/store/k-new"));
    }

    #[tokio::test]
    async fn a_failed_call_says_whether_the_agent_may_have_acted_on_it() {
        let reg = Registry::new(Arc::new(SystemClock), LinkTiming::default());
        let failure = async |timeout| {
            let call = reg.try_call("h-1", "op", Value::Null, timeout).await;
            let failure = call.unwrap_err();
            (failure.error.code, failure.unanswered)
        };
        let long = Duration::from_secs(5);
        assert_eq!(failure(long).await, ("host_offline".into(), false));

        let link = reg.attach("h-1", hello()).unwrap();
        let (refused, ()) = tokio::join!(failure(long), async {
            link.pending.resolve(1, Err(rpc::error("busy", "")));
        });
        assert_eq!(refused, ("busy".into(), false));
        let timed_out = failure(Duration::from_millis(1)).await;
        assert_eq!(timed_out, ("timeout".into(), true));
        let (dropped, ()) = tokio::join!(failure(long), async {
            reg.detach("h-1", link.conn);
        });
        assert_eq!(dropped, ("host_offline".into(), true));
    }
}
