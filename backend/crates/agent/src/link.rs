//! The outbound link to the hub: `wss://<hub>/agent` over mTLS, `hello`
//! first, then pings and stats every 15 s, requests from the hub handled
//! concurrently, Incus events pushed and streams relayed while the link is up.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use protocol::{AgentMsg, Hello, HubMsg, RpcError};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{self, Bytes, Message};
use url::Url;

use crate::files::{self, SftpServer};
use crate::host_shell::HostShell;
use crate::incus::Incus;
use crate::pulse::Pulse;
use crate::state::State;
use crate::streams::{STREAM_OUTBOX, Streams};
use crate::updates::{CleanupConfig, Updates};
use crate::{backoff, info, tls};

/// Ping and stats period.
pub const PING_EVERY: Duration = Duration::from_secs(15);
/// The link is dropped if the hub sends nothing (not even a pong) for this long.
pub const SILENCE_LIMIT: Duration = Duration::from_secs(45);
/// A link that stayed up this long resets the reconnect backoff.
pub const RESET_AFTER: Duration = Duration::from_secs(60);
/// Messages waiting to go to the hub. Events are dropped when it is full.
const OUTBOX: usize = 256;
/// Largest WebSocket message and frame either side accepts (the hub's limit too).
const MAX_MESSAGE: usize = 16 << 20;
/// Requests from the hub running at once; more are answered `busy`.
pub const MAX_INFLIGHT: usize = 64;

/// Local NixOS flake update configuration for this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateConfig {
    pub flake: PathBuf,
    pub target: String,
    pub incus_ui_input: String,
    pub allow_reboot: bool,
    pub reboot_note: Option<String>,
    /// How long a new system has to reach the hub before it is taken back.
    pub link_wait: Duration,
    pub cleanup: CleanupConfig,
}

/// What a link needs from the host.
pub struct Ctx {
    pub incus: Incus,
    /// Root for the host facts (`/` in production).
    pub root: PathBuf,
    pub host_shell: HostShell,
    pub sftp_server: SftpServer,
    pub state_dir: PathBuf,
    pub update: Option<UpdateConfig>,
    pub is_hub_host: bool,
    pub updates: Updates,
    pub pulse: Pulse,
}

pub type HubSocket = WebSocketStream<TlsStream<TcpStream>>;

/// Keep the hub link up forever: connect, run a session, and on any
/// disconnect wait `backoff::delay(attempt)` and try again.
pub async fn run(state: State, ctx: Arc<Ctx>) {
    let mut attempt = 0u32;
    loop {
        ctx.pulse.moves();
        let hello = hello(&ctx).await;
        let mut up = None;
        match connect(&state).await {
            Ok((url, ws)) => {
                tracing::info!("connected to the hub at {url}");
                let since = Instant::now();
                match session(ws, ctx.clone(), hello).await {
                    Ok(()) => tracing::info!("hub link closed"),
                    Err(e) => tracing::warn!("hub link lost: {e:#}"),
                }
                up = Some(since.elapsed());
            }
            Err(e) => tracing::warn!("cannot reach the hub: {e:#}"),
        }
        attempt = after_link(attempt, up);
        let wait = backoff::delay(attempt);
        tracing::info!("reconnecting in {} s", wait.as_secs());
        tokio::time::sleep(wait).await;
        attempt = attempt.saturating_add(1);
    }
}

/// The backoff attempt to use after a link that was up for `up` (`None`:
/// it never connected): back to 0 after a link that lasted `RESET_AFTER`.
pub fn after_link(attempt: u32, up: Option<Duration>) -> u32 {
    match up {
        Some(d) if d >= RESET_AFTER => 0,
        _ => attempt,
    }
}

/// Open `GET /agent` on the first of the hub URLs that works.
pub async fn connect(state: &State) -> anyhow::Result<(Url, HubSocket)> {
    let config = Arc::new(tls::client_config(
        &state.cert_der,
        &state.key_der,
        &state.hub.hub_fingerprint,
    )?);
    let mut failures = Vec::new();
    for raw in &state.hub.hub_urls {
        match connect_one(raw, config.clone()).await {
            Ok(found) => return Ok(found),
            Err(e) => failures.push(format!("{raw}: {e:#}")),
        }
    }
    anyhow::bail!("no hub URL worked: {}", failures.join("; "))
}

async fn connect_one(
    raw: &str,
    config: Arc<rustls::ClientConfig>,
) -> anyhow::Result<(Url, HubSocket)> {
    let url = Url::parse(raw).context("invalid URL")?;
    let mut ws_url = url.join("agent").context("invalid URL")?;
    ws_url
        .set_scheme("wss")
        .map_err(|()| anyhow::anyhow!("invalid URL"))?;
    let stream = tls::connect(&url, config).await?;
    // The same 16 MiB the hub accepts (4 MiB Incus bodies arrive JSON-wrapped).
    let limits = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let upgrade =
        tokio_tungstenite::client_async_with_config(ws_url.as_str(), stream, Some(limits));
    match tokio::time::timeout(tls::CONNECT_TIMEOUT, upgrade).await {
        Err(_) => anyhow::bail!("WebSocket upgrade timed out"),
        Ok(Ok((ws, _))) => Ok((url, ws)),
        Ok(Err(tungstenite::Error::Http(res))) if res.status() == 403 => anyhow::bail!(
            "the hub refused this agent (403): it is not enrolled there, or the host was removed"
        ),
        Ok(Err(e)) => Err(e).context("WebSocket upgrade"),
    }
}

/// The `hello` for this host. Fields that can't be read are `unknown`.
pub async fn hello(ctx: &Ctx) -> Hello {
    let incus_version = ctx.incus.server_version().await.unwrap_or_else(|e| {
        tracing::warn!("Incus version from {}: {e:#}", ctx.incus.socket().display());
        "unknown".to_owned()
    });
    let (update_enabled, allow_reboot, reboot_note) = match &ctx.update {
        Some(u) => (true, u.allow_reboot, u.reboot_note.clone()),
        None => (false, false, None),
    };
    Hello {
        agent_version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol_version: protocol::PROTOCOL_VERSION,
        hostname: info::hostname(&ctx.root),
        arch: std::env::consts::ARCH.to_owned(),
        os: info::os(&ctx.root),
        kernel: info::kernel(&ctx.root),
        incus_version,
        system: info::link_target(&ctx.root, "run/current-system"),
        booted_kernel: info::kernel_target(&ctx.root, "run/booted-system"),
        current_kernel: info::kernel_target(&ctx.root, "run/current-system"),
        update_enabled,
        allow_reboot,
        reboot_note,
        is_hub_host: ctx.is_hub_host,
        projects: true,
    }
}

pub(crate) fn text(msg: &AgentMsg) -> Message {
    Message::text(serde_json::to_string(msg).expect("agent messages serialize"))
}

/// One link session on `ws`: send `hello`, then serve until the hub closes
/// (`Ok`) or the link fails (`Err`). Tasks it started end with it.
pub async fn session<S>(ws: WebSocketStream<S>, ctx: Arc<Ctx>, hello: Hello) -> anyhow::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sink, mut stream) = ws.split();
    send(&mut sink, text(&AgentMsg::Hello(hello))).await?;

    let (tx, rx) = mpsc::channel::<AgentMsg>(OUTBOX);
    let (stream_tx, stream_rx) = mpsc::channel::<Message>(STREAM_OUTBOX);
    let streams = Streams::new(ctx.clone(), stream_tx);
    // Side by side: if both ends stopped reading while a send waits, big
    // transfers in both directions would block each other for good.
    tokio::select! {
        ended = read_hub(&mut stream, &ctx, &tx, &streams) => ended,
        ended = write_hub(&mut sink, &ctx, rx, stream_rx) => ended,
    }
}

/// Send pings, stats and everything queued, until a send fails.
async fn write_hub<K>(
    sink: &mut K,
    ctx: &Ctx,
    mut rx: mpsc::Receiver<AgentMsg>,
    mut stream_rx: mpsc::Receiver<Message>,
) -> anyhow::Result<()>
where
    K: Sink<Message, Error = tungstenite::Error> + Unpin,
{
    let mut tick = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut cpu = info::cpu_times(&ctx.root);
    let mut net = info::NetBytes::default();
    loop {
        // Not biased: neither queue can keep the other waiting.
        tokio::select! {
            _ = tick.tick() => {
                send(sink, Message::Ping(Bytes::new())).await?;
                let earlier = std::mem::replace(&mut cpu, info::cpu_times(&ctx.root));
                match info::host_info(&ctx.root) {
                    Ok(i) => {
                        let mut data = serde_json::to_value(i).expect("host info serializes");
                        // An average since the last push; left out if unknown.
                        if let (Some(now), Some(earlier)) = (cpu, earlier)
                            && let Some(used) = now.used_since(&earlier)
                        {
                            data["cpu_used"] = used.into();
                        }
                        if let Some((rx, tx)) = net.read(&ctx.root) {
                            data["net_rx"] = rx.into();
                            data["net_tx"] = tx.into();
                        }
                        if let Some(battery) = info::battery(&ctx.root) {
                            data["battery_percent"] = battery.percent.into();
                            if let Some(status) = battery.status {
                                data["battery_status"] = status.into();
                            }
                        }
                        send(sink, text(&AgentMsg::Stats { data })).await?;
                    }
                    Err(e) => tracing::warn!("host stats: {e:#}"),
                }
            }
            Some(msg) = rx.recv() => {
                if let Some(frame) = encode(msg) {
                    send(sink, frame).await?;
                }
            }
            Some(frame) = stream_rx.recv() => {
                send_stream_batch(sink, frame, &mut stream_rx).await?;
            }
        }
    }
}

/// Serve what the hub sends until it closes (`Ok`), or the link fails or is
/// silent for `SILENCE_LIMIT` (`Err`).
async fn read_hub<R>(
    stream: &mut R,
    ctx: &Arc<Ctx>,
    tx: &mpsc::Sender<AgentMsg>,
    streams: &Streams,
) -> anyhow::Result<()>
where
    R: Stream<Item = Result<Message, tungstenite::Error>> + Unpin,
{
    let mut tasks = JoinSet::new();
    let inflight = Arc::new(Semaphore::new(MAX_INFLIGHT));
    {
        let (ctx, tx) = (ctx.clone(), tx.clone());
        tasks.spawn(async move { ctx.incus.forward_events(tx).await });
    }
    let mut last_heard = Instant::now();
    let mut closing = false;
    loop {
        tokio::select! {
            Some(done) = tasks.join_next(), if !tasks.is_empty() => {
                if let Err(e) = done {
                    tracing::error!("link task failed: {e}");
                }
            }
            () = tokio::time::sleep_until(last_heard + SILENCE_LIMIT) => {
                anyhow::bail!("nothing from the hub for {} s", SILENCE_LIMIT.as_secs());
            }
            frame = stream.next() => {
                let frame = match frame {
                    None => return Ok(()),
                    Some(Ok(f)) => f,
                    // The hub sends Close but no TLS close_notify: EOF after Close is a normal end.
                    Some(Err(e)) if closing && is_eof(&e) => return Ok(()),
                    Some(Err(e)) => return Err(e).context("reading from the hub"),
                };
                last_heard = Instant::now();
                if !matches!(frame, Message::Close(_)) {
                    ctx.pulse.heard();
                }
                match frame {
                    Message::Text(t) => dispatch(&t, ctx, tx, &inflight, &mut tasks, streams),
                    Message::Binary(b) => match protocol::frame::decode(&b) {
                        Ok((id, bytes)) => streams.input(id, bytes),
                        Err(e) => tracing::warn!("unreadable frame from the hub: {e}"),
                    },
                    Message::Close(_) => closing = true,
                    _ => {}
                }
            }
        }
    }
}

/// The frame for a queued message. One over `MAX_MESSAGE` (JSON escaping can
/// make a 4 MiB body much larger) would make the hub drop the whole link: a
/// `res` is answered `too_large` instead, anything else is dropped.
fn encode(msg: AgentMsg) -> Option<Message> {
    let frame = serde_json::to_string(&msg).expect("agent messages serialize");
    if frame.len() <= MAX_MESSAGE {
        return Some(Message::text(frame));
    }
    match msg {
        AgentMsg::Res { id, .. } => Some(text(&AgentMsg::Res {
            id,
            ok: false,
            data: None,
            error: Some(RpcError {
                code: "too_large".into(),
                message: format!("the reply is over {} MiB as JSON", MAX_MESSAGE >> 20),
            }),
        })),
        _ => {
            tracing::warn!("dropping a {} byte message to the hub", frame.len());
            None
        }
    }
}

/// Send one frame to the hub; a send stuck for `SILENCE_LIMIT` drops the link.
async fn send<K>(sink: &mut K, msg: Message) -> anyhow::Result<()>
where
    K: Sink<Message, Error = tungstenite::Error> + Unpin,
{
    tokio::time::timeout(SILENCE_LIMIT, sink.send(msg))
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "sending to the hub timed out after {} s",
                SILENCE_LIMIT.as_secs()
            )
        })?
        .context("sending to the hub")
}

/// Feed `first` plus up to `STREAM_FLUSH_BATCH - 1` immediately-queued stream
/// frames, then flush once under `SILENCE_LIMIT`. Single interactive frames
/// flush immediately; bursts (such as RDP screen updates) coalesce into one
/// TLS/TCP write.
async fn send_stream_batch<K>(
    sink: &mut K,
    first: Message,
    stream_rx: &mut mpsc::Receiver<Message>,
) -> anyhow::Result<()>
where
    K: Sink<Message, Error = tungstenite::Error> + Unpin,
{
    const STREAM_FLUSH_BATCH: usize = 4;
    let batch = async {
        sink.feed(first).await?;
        for _ in 1..STREAM_FLUSH_BATCH {
            match stream_rx.try_recv() {
                Ok(more) => sink.feed(more).await?,
                Err(_) => break,
            }
        }
        sink.flush().await
    };
    tokio::time::timeout(SILENCE_LIMIT, batch)
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "sending to the hub timed out after {} s",
                SILENCE_LIMIT.as_secs()
            )
        })?
        .context("sending to the hub")
}

/// The connection just ended (after a Close from the hub, that is a normal end).
fn is_eof(e: &tungstenite::Error) -> bool {
    use std::io::ErrorKind;
    match e {
        tungstenite::Error::Io(io) => matches!(
            io.kind(),
            ErrorKind::UnexpectedEof | ErrorKind::BrokenPipe | ErrorKind::ConnectionReset
        ),
        tungstenite::Error::Protocol(
            tungstenite::error::ProtocolError::ResetWithoutClosingHandshake,
        ) => true,
        _ => false,
    }
}

fn dispatch(
    text: &str,
    ctx: &Arc<Ctx>,
    tx: &mpsc::Sender<AgentMsg>,
    inflight: &Arc<Semaphore>,
    tasks: &mut JoinSet<()>,
    streams: &Streams,
) {
    match serde_json::from_str::<HubMsg>(text) {
        Ok(HubMsg::Req { id, op, args }) => {
            let Ok(permit) = inflight.clone().try_acquire_owned() else {
                let busy = AgentMsg::Res {
                    id,
                    ok: false,
                    data: None,
                    error: Some(RpcError {
                        code: "busy".into(),
                        message: format!("{MAX_INFLIGHT} requests already running"),
                    }),
                };
                // Never block the link loop; if even the outbox is full, the hub times out.
                if tx.try_send(busy).is_err() {
                    tracing::warn!("outbox full, dropping a busy reply");
                }
                return;
            };
            let (ctx, tx) = (ctx.clone(), tx.clone());
            tasks.spawn(async move {
                let res = handle(&ctx, id, &op, args).await;
                let _ = tx.send(res).await;
                drop(permit);
            });
        }
        Ok(HubMsg::StreamOpen {
            stream_id,
            kind,
            args,
        }) => streams.open(stream_id, &kind, args),
        Ok(HubMsg::StreamResize {
            stream_id,
            cols,
            rows,
        }) => streams.resize(stream_id, cols, rows),
        Ok(HubMsg::StreamAck { stream_id, bytes }) => streams.ack(stream_id, bytes),
        Ok(HubMsg::StreamClose { stream_id }) => streams.close(stream_id),
        Err(e) => tracing::warn!("unreadable message from the hub: {e}"),
    }
}

/// Run one request and build its `res`.
pub async fn handle(ctx: &Ctx, id: u64, op: &str, args: Value) -> AgentMsg {
    let result = match op {
        "incus.request" => ctx.incus.handle_request(args).await,
        "tcp.probe_rdp" => crate::tcp_forward::probe_rdp(&ctx.incus, args).await,
        "host.info" => info::host_info(&ctx.root)
            .map(|i| serde_json::to_value(i).expect("host info serializes"))
            .map_err(|e| RpcError {
                code: "host_info_failed".into(),
                message: format!("{e:#}"),
            }),
        "host.update.check" => {
            ctx.updates
                .handle_check(&ctx.root, ctx.update.as_ref())
                .await
        }
        "host.update.preview" => {
            ctx.updates
                .handle_preview(&ctx.state_dir, ctx.update.as_ref(), args)
                .await
        }
        "host.update.start" => {
            ctx.updates
                .handle_start(&ctx.state_dir, &ctx.root, ctx.update.as_ref(), args)
                .await
        }
        "host.update.status" => {
            ctx.updates
                .handle_status(&ctx.state_dir, &ctx.root, args)
                .await
        }
        "host.rollback" => {
            ctx.updates
                .handle_rollback(&ctx.state_dir, &ctx.root, ctx.update.as_ref(), args)
                .await
        }
        "host.cleanup" => {
            ctx.updates
                .handle_cleanup(&ctx.state_dir, &ctx.root, ctx.update.as_ref(), args)
                .await
        }
        "host.cleanup.info" => {
            ctx.updates
                .handle_cleanup_info(&ctx.state_dir, &ctx.root, ctx.update.as_ref())
                .await
        }
        "host.reboot" => {
            ctx.updates
                .handle_reboot(&ctx.state_dir, ctx.update.as_ref())
                .await
        }
        "host.shutdown" => {
            ctx.updates
                .handle_shutdown(&ctx.state_dir, ctx.update.as_ref())
                .await
        }
        "host.generations" => ctx.updates.handle_generations(&ctx.root),
        "host.logs" => crate::journal::handle(Path::new("journalctl"), ctx.is_hub_host, args).await,
        op if op.starts_with("files.") => files::handle(ctx, op, args).await,
        _ => Err(RpcError {
            code: "unknown_op".into(),
            message: format!("unknown op {op:?}"),
        }),
    };
    match result {
        Ok(data) => AgentMsg::Res {
            id,
            ok: true,
            data: Some(data),
            error: None,
        },
        Err(error) => AgentMsg::Res {
            id,
            ok: false,
            data: None,
            error: Some(error),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_resets_only_after_a_long_link() {
        assert_eq!(after_link(5, None), 5);
        assert_eq!(after_link(5, Some(Duration::from_secs(59))), 5);
        assert_eq!(after_link(5, Some(RESET_AFTER)), 0);
    }
}
