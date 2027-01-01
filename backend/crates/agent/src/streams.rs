//! Streams over the hub link: each runs one program (an instance's shell or
//! console, the host's shell, or the transfer of a file) and relays its input and output. [`Streams`] is the link's side,
//! [`StreamIo`] the program's.
//!
//! All stream frames go through one queue of their own, so output can't crowd
//! out replies, and a `stream_close` comes after the last data. A stream sends
//! at most `STREAM_WINDOW` bytes that the hub hasn't acknowledged.

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use futures_util::FutureExt;
use protocol::{AgentMsg, RpcError, STREAM_CHUNK, STREAM_WINDOW, frame};
use serde_json::Value;
use tokio::sync::{Semaphore, mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::link::{Ctx, text};
use crate::{backup, exec, files, host_shell, image, iso, screen, tcp_forward};

/// Frames of all streams waiting to go to the hub.
pub const STREAM_OUTBOX: usize = 64;
/// Streams on one link; more are refused with `busy`.
pub const MAX_STREAMS: usize = 16;
/// Input waiting for one program; more ends its stream with `input_overflow`.
pub const MAX_WAITING_INPUT: usize = 1 << 20;

/// What the hub sends to a program.
#[derive(Debug, PartialEq, Eq)]
pub enum Input {
    Data(Vec<u8>),
    Resize { cols: u16, rows: u16 },
}

/// How a stream ended, sent as its `stream_close`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct StreamEnd {
    /// The program's exit code, if there is one.
    pub code: Option<i32>,
    pub error: Option<RpcError>,
}

impl From<RpcError> for StreamEnd {
    fn from(error: RpcError) -> StreamEnd {
        StreamEnd {
            code: None,
            error: Some(error),
        }
    }
}

/// The program's side of a stream.
///
/// When the hub closes the stream or the link is lost, [`Output::closed`]
/// resolves, `input` ends and [`Output::data`] fails. The program's task isn't
/// aborted then: it ends by itself, after cleaning up. Its [`StreamEnd`] is not
/// sent any more.
pub struct StreamIo {
    pub input: InputRx,
    pub output: Output,
}

/// Input for a program. A resize overtakes data that waits, and only the last
/// of several counts.
pub struct InputRx {
    data: mpsc::UnboundedReceiver<Vec<u8>>,
    /// Bytes in `data`.
    waiting: Arc<AtomicUsize>,
    size: watch::Receiver<(u16, u16)>,
    /// Never marked as seen, as in [`Output`].
    stop: watch::Receiver<Stop>,
}

impl InputRx {
    /// The next input; `None` once the stream is closed, whatever still waits.
    pub async fn recv(&mut self) -> Option<Input> {
        let mut stop = self.stop.clone();
        tokio::select! {
            biased;
            _ = stop.changed() => None,
            (cols, rows) = next_size(&mut self.size) => Some(Input::Resize { cols, rows }),
            data = self.data.recv() => {
                let bytes = data?;
                self.waiting.fetch_sub(bytes.len(), Ordering::AcqRel);
                Some(Input::Data(bytes))
            }
        }
    }

    /// The next `(cols, rows)`, for a program that is still busy with the data
    /// it took. Doesn't tell that the stream is closed: a size that waited then
    /// still comes, once, and after that it never resolves.
    pub async fn resized(&mut self) -> (u16, u16) {
        next_size(&mut self.size).await
    }
}

async fn next_size(size: &mut watch::Receiver<(u16, u16)>) -> (u16, u16) {
    if size.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
    *size.borrow_and_update()
}

/// The stream was closed by the hub, or the link is lost.
#[derive(Debug, PartialEq, Eq)]
pub struct Closed;

/// Sends a stream's output to the hub.
pub struct Output {
    id: u32,
    tx: mpsc::Sender<Message>,
    window: Arc<Window>,
    /// Never marked as seen: every clone sees the stop.
    stop: watch::Receiver<Stop>,
}

impl Output {
    /// The stream's id, for the log.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Tell the hub that the program runs. Goes before the first data.
    pub async fn opened(&self) -> Result<(), Closed> {
        let msg = text(&AgentMsg::StreamOpened { stream_id: self.id });
        self.until_closed(async { self.tx.send(msg).await.map_err(|_| Closed) })
            .await
    }

    /// Send output, in frames of at most `STREAM_CHUNK`. Waits while the
    /// hub has `STREAM_WINDOW` bytes unacknowledged.
    pub async fn data(&self, mut bytes: &[u8]) -> Result<(), Closed> {
        self.until_closed(async {
            while !bytes.is_empty() {
                let n = self.window.take(bytes.len().min(STREAM_CHUNK)).await;
                let (chunk, rest) = bytes.split_at(n);
                let msg = Message::binary(frame::encode(self.id, chunk));
                self.tx.send(msg).await.map_err(|_| Closed)?;
                bytes = rest;
            }
            Ok(())
        })
        .await
    }

    /// Resolves when the hub closed the stream or the link is lost.
    pub fn closed(&self) -> impl Future<Output = ()> + Send + use<> {
        let mut stop = self.stop.clone();
        async move {
            // An error means the link's side is gone: closed as well.
            let _ = stop.changed().await;
        }
    }

    async fn until_closed(
        &self,
        send: impl Future<Output = Result<(), Closed>>,
    ) -> Result<(), Closed> {
        tokio::select! {
            biased;
            () = self.closed() => Err(Closed),
            sent = send => sent,
        }
    }
}

/// The unacknowledged bytes of a stream.
struct Window {
    free: Semaphore,
    unacked: AtomicUsize,
}

impl Window {
    fn new() -> Window {
        Window {
            free: Semaphore::new(STREAM_WINDOW),
            unacked: AtomicUsize::new(0),
        }
    }

    /// Wait for room, then take up to `max` bytes of it.
    async fn take(&self, max: usize) -> usize {
        let first = self.free.acquire().await.expect("never closed");
        // Only this stream's program takes, so what is free stays free.
        let more = self.free.available_permits().min(max - 1);
        let rest = self.free.try_acquire_many(more as u32);
        let n = 1 + rest.map_or(0, |permits| {
            permits.forget();
            more
        });
        first.forget();
        self.unacked.fetch_add(n, Ordering::AcqRel);
        n
    }

    /// Give back `bytes`, at most what was taken.
    fn ack(&self, bytes: usize) {
        let mut n = 0;
        let _ = self
            .unacked
            .try_update(Ordering::AcqRel, Ordering::Acquire, |unacked| {
                n = bytes.min(unacked);
                Some(unacked - n)
            });
        self.free.add_permits(n);
    }
}

/// Why the link's side ended a stream.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// The hub closed it, or the link is lost: nobody waits for an answer.
    Closed,
    InputOverflow,
}

/// The link's side of one stream. Dropping it closes the stream.
struct Entry {
    data: mpsc::UnboundedSender<Vec<u8>>,
    /// Bytes in `data`.
    waiting: Arc<AtomicUsize>,
    size: watch::Sender<(u16, u16)>,
    window: Arc<Window>,
    stop: watch::Sender<Stop>,
}

type Open = Arc<Mutex<HashMap<u32, Entry>>>;

/// The streams of one link. No method waits, and an unknown id is ignored: the
/// stream may just have ended. Dropping it ends every stream.
pub struct Streams {
    ctx: Arc<Ctx>,
    tx: mpsc::Sender<Message>,
    open: Open,
}

impl Drop for Streams {
    fn drop(&mut self) {
        self.lock().clear();
    }
}

impl Streams {
    /// Streams that send their frames to `tx`.
    pub fn new(ctx: Arc<Ctx>, tx: mpsc::Sender<Message>) -> Streams {
        Streams {
            ctx,
            tx,
            open: Open::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<u32, Entry>> {
        self.open.lock().expect("no panic while locked")
    }

    /// Start a stream of `kind`.
    pub fn open(&self, id: u32, kind: &str, args: Value) {
        let ctx = self.ctx.clone();
        match kind {
            "incus.exec" => self.start(
                id,
                |io| async move { exec::exec(&ctx.incus, args, io).await },
            ),
            "incus.console" => {
                self.start(
                    id,
                    |io| async move { exec::console(&ctx.incus, args, io).await },
                )
            }
            "host.shell" => self.start(id, |io| async move {
                host_shell::host_shell(&ctx.host_shell, args, io).await
            }),
            "incus.screen" => self.start(id, |io| async move {
                screen::screen(&ctx.incus, args, io).await
            }),
            "files.read" => self.start(id, |io| async move { files::read(&ctx, args, io).await }),
            "files.write" => self.start(id, |io| async move { files::write(&ctx, args, io).await }),
            "iso.upload" => self.start(id, |io| async move { iso::upload(&ctx, args, io).await }),
            "iso.download" => {
                self.start(id, |io| async move { iso::download(&ctx, args, io).await })
            }
            "image.upload" => {
                self.start(id, |io| async move { image::upload(&ctx, args, io).await })
            }
            "image.download" => {
                self.start(
                    id,
                    |io| async move { image::download(&ctx, args, io).await },
                )
            }
            "backup.export" => {
                self.start(id, |io| async move { backup::export(&ctx, args, io).await })
            }
            "backup.import" => {
                self.start(id, |io| async move { backup::import(&ctx, args, io).await })
            }
            "tcp.forward" => self.start(id, |io| async move {
                tcp_forward::forward(&ctx.incus, args, io).await
            }),
            _ => self.refuse(id, "unknown_kind", format!("unknown stream kind {kind:?}")),
        }
    }

    fn start<F>(&self, id: u32, kind: impl FnOnce(StreamIo) -> F)
    where
        F: Future<Output = StreamEnd> + Send + 'static,
    {
        let (data, data_rx) = mpsc::unbounded_channel();
        let (size, size_rx) = watch::channel((0, 0));
        let (stop, stop_rx) = watch::channel(Stop::Closed);
        let waiting = Arc::new(AtomicUsize::new(0));
        let window = Arc::new(Window::new());
        {
            let mut open = self.lock();
            if open.contains_key(&id) {
                // Any answer would be taken for the running stream's.
                tracing::warn!("the hub opened stream {id} twice");
                return;
            }
            if open.len() >= MAX_STREAMS {
                drop(open);
                let message =
                    format!("{MAX_STREAMS} shells, screens and file transfers are already open");
                return self.refuse(id, "busy", message);
            }
            let entry = Entry {
                data,
                waiting: waiting.clone(),
                size,
                window: window.clone(),
                stop,
            };
            open.insert(id, entry);
        }
        let output = Output {
            id,
            tx: self.tx.clone(),
            window: window.clone(),
            stop: stop_rx.clone(),
        };
        let input = InputRx {
            data: data_rx,
            waiting,
            size: size_rx,
            stop: stop_rx.clone(),
        };
        // The panic hook has logged it; the hub only gets a fixed text.
        let program = AssertUnwindSafe(kind(StreamIo { input, output }))
            .catch_unwind()
            .map(|end| end.unwrap_or_else(|_| internal_error()));
        let (open, tx) = (self.open.clone(), self.tx.clone());
        tokio::spawn(run(id, program, stop_rx, window, open, tx));
    }

    fn refuse(&self, id: u32, code: &str, message: String) {
        let error = RpcError {
            code: code.to_owned(),
            message,
        };
        let (tx, msg) = (self.tx.clone(), close_msg(id, error.into()));
        // The queue may be full, and this must not wait.
        tokio::spawn(async move { tx.send(msg).await });
    }

    /// Input for the program. An empty frame signals end-of-input for streams
    /// whose total size is not known upfront.
    pub fn input(&self, id: u32, bytes: &[u8]) {
        let mut open = self.lock();
        let Some(entry) = open.get(&id) else { return };
        let len = bytes.len();
        if len > 0 && entry.waiting.fetch_add(len, Ordering::AcqRel) + len > MAX_WAITING_INPUT {
            entry.stop.send_replace(Stop::InputOverflow);
            open.remove(&id);
            return;
        }
        // Fails if the program takes no more input: it is about to end.
        let _ = entry.data.send(bytes.to_vec());
    }

    /// The new size of the terminal.
    pub fn resize(&self, id: u32, cols: u16, rows: u16) {
        if let Some(entry) = self.lock().get(&id) {
            entry.size.send_replace((cols, rows));
        }
    }

    /// The hub took `bytes` more of the output.
    pub fn ack(&self, id: u32, bytes: u32) {
        if let Some(entry) = self.lock().get(&id) {
            entry.window.ack(bytes as usize);
        }
    }

    /// End the stream. The hub gets no answer.
    pub fn close(&self, id: u32) {
        self.lock().remove(&id);
    }
}

/// Run a stream's program to its end and tell the hub, unless the hub closed
/// the stream before. The program and the `stream_close` share this task, so
/// no data can slip in after the close.
async fn run(
    id: u32,
    program: impl Future<Output = StreamEnd>,
    mut stop: watch::Receiver<Stop>,
    window: Arc<Window>,
    open: Open,
    tx: mpsc::Sender<Message>,
) {
    let mut program = pin!(program);
    let ended = tokio::select! {
        biased;
        _ = stop.changed() => None,
        end = &mut program => Some(end),
    };
    // Before the close goes out: the hub may open another stream right after it.
    // The id may belong to a newer stream by now.
    let was_open = {
        let mut open = open.lock().expect("no panic while locked");
        let own = open
            .get(&id)
            .is_some_and(|e| Arc::ptr_eq(&e.window, &window));
        own && open.remove(&id).is_some()
    };
    let still_runs = ended.is_none();
    let end = match ended {
        Some(end) if was_open => Some(end),
        _ if *stop.borrow() == Stop::InputOverflow => Some(StreamEnd::from(RpcError {
            code: "input_overflow".to_owned(),
            message: "the program isn't reading its input".to_owned(),
        })),
        _ => None,
    };
    let tell = async {
        if let Some(end) = end {
            // Fails if the link is lost.
            let _ = tx.send(close_msg(id, end)).await;
        }
    };
    let clean_up = async {
        if still_runs {
            program.await;
        }
    };
    tokio::join!(tell, clean_up);
}

fn internal_error() -> StreamEnd {
    StreamEnd::from(RpcError {
        code: "internal".to_owned(),
        message: "the agent failed; see its log".to_owned(),
    })
}

fn close_msg(stream_id: u32, end: StreamEnd) -> Message {
    text(&AgentMsg::StreamClose {
        stream_id,
        code: end.code,
        error: end.error,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::incus::Incus;

    /// A context without anything on the host.
    pub(crate) fn ctx() -> Arc<Ctx> {
        Arc::new(Ctx {
            incus: Incus::new("/nonexistent"),
            root: "/nonexistent".into(),
            host_shell: host_shell::HostShell::login("/nonexistent".into(), "root").unwrap(),
            sftp_server: None,
            state_dir: "/nonexistent".into(),
            update: None,
            is_hub_host: false,
            updates: crate::updates::Updates::new(),
            pulse: crate::pulse::Pulse::default(),
        })
    }

    /// Runs `kind` as a stream that sends to `tx`, until the result is dropped.
    pub(crate) fn run<F>(tx: mpsc::Sender<Message>, kind: impl FnOnce(StreamIo) -> F) -> Streams
    where
        F: Future<Output = StreamEnd> + Send + 'static,
    {
        let streams = Streams::new(ctx(), tx);
        streams.start(1, kind);
        streams
    }

    #[tokio::test]
    async fn a_panic_ends_the_stream_and_frees_its_slot() {
        let (tx, mut rx) = mpsc::channel(STREAM_OUTBOX);
        let streams = Streams::new(ctx(), tx);
        streams.start(1, |_io| async { panic!("something private") });
        let msg = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("the hub should be told");
        let error = RpcError {
            code: "internal".into(),
            message: "the agent failed; see its log".into(),
        };
        assert_eq!(msg, Some(close_msg(1, error.into())));
        assert!(streams.lock().is_empty());
    }
}
