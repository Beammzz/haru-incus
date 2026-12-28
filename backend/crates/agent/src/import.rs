//! A file on its way into Incus, as `iso.rs` and `image.rs` send it: nothing is
//! kept here. It is passed on in a `POST` whose end stays open until all is
//! there and right. Incus takes one that breaks off for an error and leaves
//! nothing.

use std::io;
use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use futures_util::stream;
use http_body_util::{BodyExt, Limited, StreamBody};
use hyper::body::{Body, Bytes, Frame};
use hyper::{header, http::request};
use hyper_util::rt::TokioIo;
use protocol::RpcError;
use serde_json::{Value, json};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::exec::refusal;
use crate::incus::{Incus, MAX_BODY, err};
use crate::info::disk;
use crate::streams::Output;

/// A transfer ends if a server sends nothing, or Incus takes nothing, for this
/// long.
pub(crate) const STALLED: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(60)
};
/// Incus answers as soon as it has the last byte, and works on the file after
/// that. A bit less than the hub waits.
const REPLY_TIMEOUT: Duration = Duration::from_secs(100);
/// Pieces and bytes on their way to Incus. A slow one slows down the sender.
const WAITING_PIECES: usize = 2;
const WAITING_BYTES: usize = 64 << 10;

type Result<T> = std::result::Result<T, RpcError>;

enum Part {
    Bytes(Bytes),
    /// All is there and right.
    End,
}

/// The body of an [`Import`]. It ends only with [`Part::End`]: a sender that is
/// gone before is an error, which cuts the connection.
fn body(parts: mpsc::Receiver<Part>) -> impl Body<Data = Bytes, Error = io::Error> + Send {
    StreamBody::new(stream::unfold(Some(parts), |parts| async {
        let mut parts = parts?;
        match parts.recv().await {
            Some(Part::Bytes(bytes)) => Some((Ok(Frame::data(bytes)), Some(parts))),
            Some(Part::End) => None,
            None => Some((Err(io::Error::other("cut off")), None)),
        }
    }))
}

/// A file on its way into Incus, over a connection of its own. Dropping it
/// before [`Import::finish`] makes Incus throw away what it has.
pub(crate) struct Import {
    parts: mpsc::Sender<Part>,
    /// The operation. It comes early only if Incus refuses.
    reply: Pin<Box<dyn Future<Output = Result<String>> + Send>>,
    /// Closed with this.
    _connection: JoinSet<()>,
}

impl Import {
    /// Start `request`, a `POST` whose body is what [`Import::send`] gets.
    pub(crate) async fn start(incus: &Incus, request: request::Builder) -> Result<Import> {
        let unavailable = |e: anyhow::Error| err("incus_unavailable", format!("{e:#}"));
        let (parts, waiting) = mpsc::channel(WAITING_PIECES);
        let request = request
            .header(header::HOST, "localhost")
            .body(body(waiting))
            .map_err(|e| err("bad_args", e.to_string()))?;
        let connect = async {
            let stream = UnixStream::connect(incus.socket()).await?;
            let builder = hyper::client::conn::http1::Builder::new()
                .max_buf_size(WAITING_BYTES)
                .handshake(TokioIo::new(stream));
            anyhow::Ok(builder.await?)
        };
        let (mut sender, connection) = connect.await.map_err(unavailable)?;
        let mut task = JoinSet::new();
        task.spawn(async move {
            // The reply tells of a failure.
            let _ = connection.await;
        });
        let sent = sender.send_request(request);
        let reply = async move {
            let _sender = sender;
            let reply = sent.await.map_err(|e| unavailable(e.into()))?;
            let status = reply.status().as_u16();
            let body = Limited::new(reply.into_body(), MAX_BODY).collect().await;
            let body = body.map(|b| b.to_bytes()).unwrap_or_default();
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            if status >= 400 {
                return Err(refusal(status, &body));
            }
            let operation = body["operation"].as_str().map(str::to_owned);
            operation.ok_or_else(|| err("incus_error", "Incus gave an unusable reply"))
        };
        Ok(Import {
            parts,
            reply: Box::pin(reply),
            _connection: task,
        })
    }

    /// Pass on a piece, once there is room for it. After an error there is no
    /// use for this any more.
    pub(crate) async fn send(&mut self, bytes: Bytes) -> Result<()> {
        tokio::select! {
            biased;
            reply = &mut self.reply => Err(early(reply)),
            sent = timeout(STALLED, self.parts.send(Part::Bytes(bytes))) => match sent {
                Ok(Ok(())) => Ok(()),
                // The connection is gone.
                Ok(Err(_)) => Err(early((&mut self.reply).await)),
                Err(_) => {
                    let why = format!("Incus took nothing for {} s", STALLED.as_secs());
                    Err(err("incus_unavailable", why))
                }
            }
        }
    }

    /// All is there and right: end the body. Gives the operation that Incus
    /// has started.
    pub(crate) async fn finish(self) -> Result<String> {
        // Fails if the connection is gone, which the reply tells.
        let end = async {
            let _ = self.parts.send(Part::End).await;
            self.reply.await
        };
        let late = |_| {
            err(
                "incus_unavailable",
                "Incus didn't answer after the last byte",
            )
        };
        timeout(REPLY_TIMEOUT, end).await.map_err(late)?
    }
}

/// Why Incus answered before it had all.
fn early(reply: Result<String>) -> RpcError {
    let why = "Incus didn't wait for the end of the file";
    reply.err().unwrap_or_else(|| err("incus_error", why))
}

/// The last line: `{"operation": "/1.0/operations/…"}`, in which Incus works on
/// the file.
pub(crate) async fn operation_line(output: &Output, operation: String) {
    let line = format!("{}\n", json!({"operation": operation}));
    let _ = output.data(line.as_bytes()).await;
}

/// The bytes free on the file system of `dir`.
pub(crate) fn free_in(dir: &Path) -> Option<u64> {
    let (total, used) = disk(dir).ok()?;
    Some(total.saturating_sub(used))
}

/// The bytes free where Incus writes the file first: its own folder.
pub(crate) fn free(incus: &Incus) -> Option<u64> {
    free_in(incus.socket().parent()?)
}

/// `needed` bytes have to fit there. `why` says that they don't, from what is
/// free and what is needed, in MiB.
pub(crate) fn check_room(
    free: Option<u64>,
    needed: u64,
    why: impl FnOnce(u64, u64) -> String,
) -> Result<()> {
    // Not known: Incus will say it.
    let Some(free) = free.filter(|free| *free < needed) else {
        return Ok(());
    };
    Err(err("no_space", why(free >> 20, needed >> 20)))
}
