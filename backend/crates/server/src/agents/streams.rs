//! Streams over an agent link: each is one program on the host (an instance's
//! shell or console). [`Streams`] is the link's side, [`AgentStream`] the side
//! of whoever opened it.
//!
//! Reading the link never waits for a stream: what the agent sends goes into an
//! unbounded queue per stream, and the window bounds what can be in it. Frames
//! to the agent share one queue per link, apart from the calls' queue, so
//! pasted text can't make a call `busy`.

use std::collections::HashMap;
use std::future::poll_fn;
use std::sync::{Arc, Mutex, MutexGuard};

use axum::body::Bytes;
use axum::extract::ws::Message;
use protocol::{HubMsg, RpcError, STREAM_CHUNK, STREAM_WINDOW, frame};
use serde_json::Value;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::mpsc::{
    Sender, UnboundedReceiver, UnboundedSender, WeakSender, unbounded_channel,
};

use crate::agents::rpc::{BUSY, error, host_offline};

/// Frames of all streams waiting to go out on one link.
pub const STREAM_OUTBOX: usize = 64;
/// The agent broke the rules of the protocol.
pub const PROTOCOL_ERROR: &str = "protocol_error";

/// What the agent says about a stream.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// The program runs.
    Opened,
    /// Output. Give its length to [`AgentStream::ack`] once it is dealt with.
    Data(Bytes),
    /// The end, always the last event: the program's exit code if it has one,
    /// or why there is no more. Also when the link is lost.
    Closed {
        code: Option<i32>,
        error: Option<RpcError>,
    },
}

impl From<RpcError> for StreamEvent {
    fn from(error: RpcError) -> Self {
        StreamEvent::Closed {
            code: None,
            error: Some(error),
        }
    }
}

struct Entry {
    events: UnboundedSender<StreamEvent>,
    opened: bool,
    /// Output the agent has not got an ack for.
    unacked: usize,
}

struct Inner {
    /// Set when the link is gone: nothing new is accepted.
    closed: bool,
    /// Ids are never used twice: the agent may still say something about the
    /// old stream. `None`: used up.
    next_id: Option<u32>,
    open: HashMap<u32, Entry>,
}

/// The streams of one link. No method waits, and an unknown id is ignored: the
/// stream may just have ended.
pub struct Streams {
    /// Weak, since an [`AgentStream`] may outlive its link.
    tx: WeakSender<Message>,
    inner: Mutex<Inner>,
}

impl Streams {
    /// Streams that send their frames to `tx`.
    pub fn new(tx: &Sender<Message>) -> Arc<Streams> {
        Arc::new(Streams {
            tx: tx.downgrade(),
            inner: Mutex::new(Inner {
                closed: false,
                next_id: Some(1),
                open: HashMap::new(),
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }

    /// Ask the agent for a stream of `kind`.
    pub fn open(self: &Arc<Self>, kind: &str, args: Value) -> Result<AgentStream, RpcError> {
        let tx = self.tx.upgrade().ok_or_else(host_offline)?;
        // Locked until the entry is there, for the agent may answer at once.
        let mut inner = self.lock();
        if inner.closed {
            return Err(host_offline());
        }
        let id = inner
            .next_id
            .ok_or_else(|| error(BUSY, "this link has had too many shells"))?;
        let open = HubMsg::StreamOpen {
            stream_id: id,
            kind: kind.to_owned(),
            args,
        };
        tx.try_send(text(&open)).map_err(|e| match e {
            TrySendError::Full(_) => error(BUSY, "too much queued for this host"),
            TrySendError::Closed(_) => host_offline(),
        })?;
        inner.next_id = id.checked_add(1);
        let (events, events_rx) = unbounded_channel();
        let entry = Entry {
            events,
            opened: false,
            unacked: 0,
        };
        inner.open.insert(id, entry);
        drop(inner);
        Ok(AgentStream {
            id,
            streams: self.clone(),
            events: Mutex::new(events_rx),
        })
    }

    /// The agent sent `stream_opened`.
    pub fn opened(&self, id: u32) {
        if let Some(entry) = self.lock().open.get_mut(&id)
            && !std::mem::replace(&mut entry.opened, true)
        {
            let _ = entry.events.send(StreamEvent::Opened);
        }
    }

    /// The agent sent output. More than the window allows ends the stream, or
    /// the queue of a slow client would grow without end.
    pub fn data(&self, id: u32, bytes: &[u8]) {
        let mut inner = self.lock();
        let Some(entry) = inner.open.get_mut(&id) else {
            return;
        };
        if bytes.is_empty() {
            return;
        }
        entry.unacked += bytes.len();
        if entry.unacked <= STREAM_WINDOW {
            // A copy: a part of the link's read buffer would keep all of it.
            let _ = entry
                .events
                .send(StreamEvent::Data(Bytes::copy_from_slice(bytes)));
            return;
        }
        let entry = inner.open.remove(&id).expect("just found");
        drop(inner);
        let why = "the host's agent sent more than it may";
        let _ = entry.events.send(error(PROTOCOL_ERROR, why).into());
        self.send_close(id);
    }

    /// The agent sent `stream_close`. It gets no answer.
    pub fn closed(&self, id: u32, code: Option<i32>, error: Option<RpcError>) {
        if let Some(entry) = self.lock().open.remove(&id) {
            let _ = entry.events.send(StreamEvent::Closed { code, error });
        }
    }

    /// The link is gone, and with it what ran in its streams.
    pub fn fail_all(&self) {
        let open = {
            let mut inner = self.lock();
            inner.closed = true;
            std::mem::take(&mut inner.open)
        };
        for entry in open.into_values() {
            let _ = entry.events.send(host_offline().into());
        }
    }

    /// Send `stream_close` without waiting: a full queue gets a task that does.
    fn send_close(&self, stream_id: u32) {
        let Some(tx) = self.tx.upgrade() else { return };
        let close = text(&HubMsg::StreamClose { stream_id });
        if let Err(TrySendError::Full(close)) = tx.try_send(close)
            // None when the hub is shutting down, and every link with it.
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            // Ends at the latest with the link, which drops the queue.
            runtime.spawn(async move { tx.send(close).await });
        }
    }
}

/// One open stream. Dropping it ends the program on the host.
pub struct AgentStream {
    id: u32,
    streams: Arc<Streams>,
    /// Only locked to poll: the relay reads events beside sending input.
    events: Mutex<UnboundedReceiver<StreamEvent>>,
}

impl AgentStream {
    /// The next event. Cancel-safe; only one caller at a time.
    pub async fn next(&self) -> StreamEvent {
        poll_fn(|cx| self.events.lock().unwrap().poll_recv(cx))
            .await
            // After the end.
            .unwrap_or_else(|| host_offline().into())
    }

    /// Send input to the program, in frames of at most `STREAM_CHUNK`. Waits
    /// for room in the link's queue; fails with `host_offline`.
    pub async fn input(&self, bytes: &[u8]) -> Result<(), RpcError> {
        for chunk in bytes.chunks(STREAM_CHUNK) {
            self.send(Message::binary(frame::encode(self.id, chunk)))
                .await?;
        }
        Ok(())
    }

    /// Tell the program the new size of the terminal.
    pub async fn resize(&self, cols: u16, rows: u16) {
        let resize = HubMsg::StreamResize {
            stream_id: self.id,
            cols,
            rows,
        };
        // Fails if the link is lost; `next` says so.
        let _ = self.send(text(&resize)).await;
    }

    /// `bytes` more of the output are dealt with: the agent may send as many.
    pub async fn ack(&self, bytes: usize) {
        {
            let mut inner = self.streams.lock();
            let Some(entry) = inner.open.get_mut(&self.id) else {
                return;
            };
            // Before the agent hears of it.
            entry.unacked = entry.unacked.saturating_sub(bytes);
        }
        let ack = HubMsg::StreamAck {
            stream_id: self.id,
            bytes: bytes as u32,
        };
        let _ = self.send(text(&ack)).await;
    }

    async fn send(&self, msg: Message) -> Result<(), RpcError> {
        let tx = self.streams.tx.upgrade().ok_or_else(host_offline)?;
        tx.send(msg).await.map_err(|_| host_offline())
    }
}

impl Drop for AgentStream {
    fn drop(&mut self) {
        let open = self.streams.lock().open.remove(&self.id).is_some();
        if open {
            self.streams.send_close(self.id);
        }
    }
}

fn text(msg: &HubMsg) -> Message {
    Message::text(serde_json::to_string(msg).expect("hub messages serialize"))
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::json;
    use tokio::sync::mpsc;

    use super::*;

    fn parse(msg: Message) -> HubMsg {
        serde_json::from_str(msg.to_text().unwrap()).unwrap()
    }

    /// What is in the link's queue.
    pub(crate) fn queued(rx: &mut mpsc::Receiver<Message>) -> Vec<HubMsg> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(parse)
            .collect()
    }

    fn open(streams: &Arc<Streams>) -> AgentStream {
        streams.open("incus.exec", json!({})).unwrap()
    }

    #[tokio::test]
    async fn a_close_is_not_lost_when_the_queue_is_full() {
        let (tx, mut rx) = mpsc::channel(STREAM_OUTBOX);
        let streams = Streams::new(&tx);
        let stream = open(&streams);
        for _ in 1..STREAM_OUTBOX {
            stream.input(b"x").await.unwrap();
        }
        let refused = streams.open("incus.exec", json!({})).err().unwrap();
        assert_eq!(refused.code, BUSY);
        drop(stream);
        // The link is slow, not lost.
        let mut last = None;
        for _ in 0..=STREAM_OUTBOX {
            let next = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv());
            last = next.await.expect("the close is lost");
        }
        assert_eq!(last.map(parse), Some(HubMsg::StreamClose { stream_id: 1 }));
    }

    #[tokio::test]
    async fn an_id_is_not_used_twice_and_only_open_streams_are_closed() {
        let (tx, mut rx) = mpsc::channel(STREAM_OUTBOX);
        let streams = Streams::new(&tx);
        let first = open(&streams);
        streams.closed(first.id, Some(0), None);
        // The agent closed it: no answer, and no ack for what it had sent.
        first.ack(1).await;
        drop(first);
        let second = open(&streams);
        // Late words about the first don't reach the second.
        streams.data(1, b"late");
        streams.closed(1, None, None);
        drop(second);
        let ids: Vec<_> = queued(&mut rx)
            .into_iter()
            .map(|msg| match msg {
                HubMsg::StreamOpen { stream_id, .. } => ("open", stream_id),
                HubMsg::StreamClose { stream_id } => ("close", stream_id),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(ids, [("open", 1), ("open", 2), ("close", 2)]);

        streams.lock().next_id = Some(u32::MAX);
        drop(open(&streams));
        let refused = streams.open("incus.exec", json!({})).err().unwrap();
        assert_eq!(refused.code, BUSY);
    }

    #[tokio::test]
    async fn a_lost_link_ends_its_streams_and_takes_no_more() {
        let (tx, mut rx) = mpsc::channel(STREAM_OUTBOX);
        let streams = Streams::new(&tx);
        let stream = open(&streams);
        streams.data(stream.id, b"last words");
        streams.fail_all();
        assert_eq!(
            stream.next().await,
            StreamEvent::Data(Bytes::from_static(b"last words"))
        );
        for _ in 0..2 {
            assert_eq!(stream.next().await, host_offline().into());
        }
        assert_eq!(
            streams.open("incus.exec", json!({})).err().unwrap(),
            host_offline()
        );
        queued(&mut rx);
        drop(tx);
        // The stream doesn't keep the link's queue open.
        assert!(rx.recv().await.is_none());
        assert_eq!(stream.input(b"x").await, Err(host_offline()));
    }
}
