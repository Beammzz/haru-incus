//! Streams over an agent link: each is one program on the host (an instance's
//! shell or console, or a shell on the host itself). [`Streams`] is the link's
//! side, [`AgentStream`] the side of whoever opened it.
//!
//! Reading the link never waits for a stream: what the agent sends goes into a
//! queue per stream, and the window bounds what can be in it.
//!
//! Frames to the agent share one queue per link, apart from the calls' queue, so
//! pasted text can't make a call `busy`. That queue has no limit of its own, so
//! nothing ever waits for room in it. What goes in is limited instead: opens per
//! link, input and sizes per stream, and one ack and one close for each stream.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::body::Bytes;
use axum::extract::ws::Message;
use protocol::{HubMsg, RpcError, STREAM_CHUNK, STREAM_WINDOW, frame};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

use crate::agents::rpc::{BUSY, error, host_offline};

/// `stream_open`s waiting to go out on one link; one more is `busy`.
pub const MAX_OPENING: usize = 64;
/// Frames of input (or new sizes) of one stream waiting to go out. Few, since
/// other streams and this one's `stream_close` have to wait for them.
pub const MAX_INPUT: usize = 2;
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

/// Something for the agent; [`Streams::to_send`] makes the frame.
pub enum Queued {
    /// A frame, and the place it takes until it is sent.
    Frame(Message, Option<OwnedSemaphorePermit>),
    /// An ack for this stream, of all that is due when its turn comes.
    Ack(u32),
}

/// The events of one stream that nobody has taken yet.
#[derive(Default)]
struct Events {
    queue: Mutex<Queue>,
    added: Notify,
}

#[derive(Default)]
struct Queue {
    events: VecDeque<StreamEvent>,
    /// Output after `events`. Small chunks are merged here: on its own, one
    /// costs far more memory than its bytes.
    tail: Vec<u8>,
}

impl Queue {
    fn end_tail(&mut self) {
        if !self.tail.is_empty() {
            let data = std::mem::take(&mut self.tail);
            self.events.push_back(StreamEvent::Data(data.into()));
        }
    }
}

impl Events {
    fn push(&self, event: StreamEvent) {
        let mut queue = self.queue.lock().unwrap();
        queue.end_tail();
        queue.events.push_back(event);
        self.added.notify_one();
    }

    /// Copies: a part of the link's read buffer would keep all of it.
    fn push_data(&self, bytes: &[u8]) {
        let mut queue = self.queue.lock().unwrap();
        if queue.tail.len() + bytes.len() > STREAM_CHUNK {
            queue.end_tail();
        }
        queue.tail.extend_from_slice(bytes);
        self.added.notify_one();
    }

    /// The first event. `Closed` stays: nothing comes after it.
    fn take(&self) -> Option<StreamEvent> {
        let mut queue = self.queue.lock().unwrap();
        if queue.events.is_empty() {
            queue.end_tail();
        }
        match queue.events.front() {
            Some(end @ StreamEvent::Closed { .. }) => Some(end.clone()),
            _ => queue.events.pop_front(),
        }
    }
}

struct Entry {
    events: Arc<Events>,
    /// [`MAX_INPUT`] places. Closed when the link is lost: that ends the wait
    /// for one, also while the link's task is stuck in a send.
    places: Arc<Semaphore>,
    opened: bool,
    /// Output that no ack has left the queue for. The agent's own window opens
    /// later, when the ack arrives, so this never cuts off one that keeps to it.
    unacked: usize,
    /// The part of `unacked` that the app has taken. Above 0: a
    /// [`Queued::Ack`] is in the queue.
    due: usize,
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
    tx: WeakUnboundedSender<Queued>,
    /// [`MAX_OPENING`] places.
    opening: Arc<Semaphore>,
    inner: Mutex<Inner>,
}

impl Streams {
    /// Streams that send their frames to `tx`.
    pub fn new(tx: &UnboundedSender<Queued>) -> Arc<Streams> {
        Arc::new(Streams {
            tx: tx.downgrade(),
            opening: Arc::new(Semaphore::new(MAX_OPENING)),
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
        let place = self.opening.clone().try_acquire_owned();
        let place = place.map_err(|_| error(BUSY, "too much queued for this host"))?;
        self.send(text(&open), Some(place))?;
        inner.next_id = id.checked_add(1);
        let events = Arc::new(Events::default());
        let places = Arc::new(Semaphore::new(MAX_INPUT));
        let entry = Entry {
            events: events.clone(),
            places: places.clone(),
            opened: false,
            unacked: 0,
            due: 0,
        };
        inner.open.insert(id, entry);
        drop(inner);
        Ok(AgentStream {
            id,
            streams: self.clone(),
            events,
            places,
        })
    }

    /// The agent sent `stream_opened`.
    pub fn opened(&self, id: u32) {
        if let Some(entry) = self.lock().open.get_mut(&id)
            && !std::mem::replace(&mut entry.opened, true)
        {
            entry.events.push(StreamEvent::Opened);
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
            entry.events.push_data(bytes);
            return;
        }
        let entry = inner.open.remove(&id).expect("just found");
        drop(inner);
        let why = "the host's agent sent more than it may";
        entry.events.push(error(PROTOCOL_ERROR, why).into());
        self.send_close(id);
    }

    /// The agent sent `stream_close`. It gets no answer.
    pub fn closed(&self, id: u32, code: Option<i32>, error: Option<RpcError>) {
        if let Some(entry) = self.lock().open.remove(&id) {
            entry.events.push(StreamEvent::Closed { code, error });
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
            entry.places.close();
            entry.events.push(host_offline().into());
        }
    }

    /// The next frame for the agent, with its place, from what was queued.
    /// `None` for the ack of a stream that has ended meanwhile.
    pub fn to_send(&self, queued: Queued) -> Option<(Message, Option<OwnedSemaphorePermit>)> {
        let stream_id = match queued {
            Queued::Frame(msg, place) => return Some((msg, place)),
            Queued::Ack(stream_id) => stream_id,
        };
        let mut inner = self.lock();
        let entry = inner.open.get_mut(&stream_id)?;
        let bytes = std::mem::take(&mut entry.due);
        entry.unacked -= bytes;
        let ack = HubMsg::StreamAck {
            stream_id,
            bytes: bytes as u32,
        };
        Some((text(&ack), None))
    }

    /// Never waits, for the `Drop` of a stream.
    fn send_close(&self, stream_id: u32) {
        // Fails if the link is lost, and the stream with it.
        let _ = self.send(text(&HubMsg::StreamClose { stream_id }), None);
    }

    fn send(&self, msg: Message, place: Option<OwnedSemaphorePermit>) -> Result<(), RpcError> {
        let tx = self.tx.upgrade().ok_or_else(host_offline)?;
        tx.send(Queued::Frame(msg, place))
            .map_err(|_| host_offline())
    }
}

/// One open stream. Dropping it ends the program on the host.
pub struct AgentStream {
    id: u32,
    streams: Arc<Streams>,
    events: Arc<Events>,
    places: Arc<Semaphore>,
}

impl AgentStream {
    /// The next event. Cancel-safe; only one caller at a time.
    pub async fn next(&self) -> StreamEvent {
        loop {
            if let Some(event) = self.events.take() {
                return event;
            }
            self.events.added.notified().await;
        }
    }

    /// Take the next already-queued event without waiting, if any.
    pub fn try_next(&self) -> Option<StreamEvent> {
        self.events.take()
    }

    /// Send input to the program, in frames of at most `STREAM_CHUNK`. Waits
    /// while [`MAX_INPUT`] are queued; `host_offline` once the link is lost.
    pub async fn input(&self, bytes: &[u8]) -> Result<(), RpcError> {
        for chunk in bytes.chunks(STREAM_CHUNK) {
            self.send(Message::binary(frame::encode(self.id, chunk)))
                .await?;
        }
        Ok(())
    }

    /// Signal end-of-input to a streaming consumer (such as `backup.import`
    /// without an upfront `size`) by sending an empty binary frame.
    pub async fn finish_input(&self) -> Result<(), RpcError> {
        self.send(Message::binary(frame::encode(self.id, b"")))
            .await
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
    /// Never waits. What comes due before the ack's turn goes out with it.
    pub fn ack(&self, bytes: usize) {
        let mut inner = self.streams.lock();
        let Some(entry) = inner.open.get_mut(&self.id) else {
            return;
        };
        let queued = entry.due > 0;
        entry.due = (entry.due + bytes).min(entry.unacked);
        if !queued
            && entry.due > 0
            && let Some(tx) = self.streams.tx.upgrade()
        {
            // Fails if the link is lost; `next` says so.
            let _ = tx.send(Queued::Ack(self.id));
        }
    }

    /// Send something the app can make a lot of, once there is a place for it.
    async fn send(&self, msg: Message) -> Result<(), RpcError> {
        let place = self.places.clone().acquire_owned().await;
        let place = place.map_err(|_| host_offline())?;
        self.streams.send(msg, Some(place))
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
    use std::time::Duration;

    use serde_json::json;
    use tokio::sync::mpsc;
    use tokio::time::timeout;

    use super::*;

    const SOON: Duration = Duration::from_millis(500);

    /// A link whose task is stuck in a send: it takes nothing from the queue,
    /// but keeps it.
    pub(crate) struct Link {
        pub streams: Arc<Streams>,
        _tx: mpsc::UnboundedSender<Queued>,
        rx: mpsc::UnboundedReceiver<Queued>,
    }

    impl Link {
        pub fn new() -> Link {
            let (tx, rx) = mpsc::unbounded_channel();
            let streams = Streams::new(&tx);
            Link {
                streams,
                _tx: tx,
                rx,
            }
        }

        pub fn open(&self) -> AgentStream {
            self.streams.open("incus.exec", json!({})).unwrap()
        }

        /// Open streams until there is no room for one more.
        pub fn fill(&self) -> Vec<AgentStream> {
            let mut streams = Vec::new();
            loop {
                match self.streams.open("incus.exec", json!({})) {
                    Ok(stream) => streams.push(stream),
                    Err(e) => {
                        assert_eq!(e.code, BUSY);
                        assert!(streams.len() <= MAX_OPENING);
                        return streams;
                    }
                }
            }
        }

        /// Take what is in the queue.
        pub fn queued(&mut self) -> Vec<Message> {
            queued(&self.streams, &mut self.rx)
        }

        /// [`Link::queued`], which must be messages.
        pub fn messages(&mut self) -> Vec<HubMsg> {
            self.queued().into_iter().map(parse).collect()
        }
    }

    pub(crate) fn queued(
        streams: &Streams,
        rx: &mut mpsc::UnboundedReceiver<Queued>,
    ) -> Vec<Message> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|queued| streams.to_send(queued))
            .map(|(msg, _)| msg)
            .collect()
    }

    pub(crate) fn parse(msg: Message) -> HubMsg {
        serde_json::from_str(msg.to_text().unwrap()).unwrap()
    }

    /// While one shell takes in a paste that the link can't send.
    #[tokio::test]
    async fn a_big_paste_holds_up_neither_other_shells_nor_a_close() {
        let mut link = Link::new();
        let (pasting, other) = (Arc::new(link.open()), link.open());
        link.queued();
        let paste = tokio::spawn({
            let pasting = pasting.clone();
            async move { pasting.input(&vec![b'p'; 2 << 20]).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!paste.is_finished());

        timeout(SOON, other.input(b"ls"))
            .await
            .expect("the other shell's input waits for the paste")
            .unwrap();
        paste.abort();
        let _ = paste.await;
        drop(pasting);
        let sent = link.queued();
        let ahead: usize = sent.iter().map(|m| m.clone().into_data().len()).sum();
        assert!(
            ahead < 64 << 10,
            "{ahead} bytes of the paste are in the way"
        );
        let last = parse(sent.last().unwrap().clone());
        assert_eq!(last, HubMsg::StreamClose { stream_id: 1 });
        assert_eq!(
            sent[sent.len() - 2],
            Message::binary(frame::encode(2, b"ls"))
        );
    }

    /// The link's task may be stuck in a send for a long time after this.
    #[tokio::test]
    async fn input_stops_waiting_when_the_link_is_lost() {
        let link = Link::new();
        let stream = Arc::new(link.open());
        let paste = tokio::spawn({
            let stream = stream.clone();
            async move { stream.input(&vec![b'p'; 2 << 20]).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!paste.is_finished());
        link.streams.fail_all();
        let result = timeout(SOON, paste).await.expect("still waiting");
        assert_eq!(result.unwrap(), Err(host_offline()));
    }

    #[tokio::test]
    async fn a_close_is_not_lost_when_the_queue_is_full() {
        let mut link = Link::new();
        let streams = link.fill();
        assert_eq!(streams.len(), MAX_OPENING);
        drop(streams);
        let sent = link.messages();
        let closes = &sent[MAX_OPENING..];
        assert_eq!(closes.len(), MAX_OPENING);
        assert!(
            closes
                .iter()
                .all(|m| matches!(m, HubMsg::StreamClose { .. }))
        );
        // There is room again.
        link.open();
    }

    /// The bytes of the acks for stream 1 that are in the queue.
    fn acked(link: &mut Link) -> usize {
        let acks = link.messages().into_iter().filter_map(|msg| match msg {
            HubMsg::StreamAck { stream_id, bytes } => {
                assert_eq!(stream_id, 1);
                Some(bytes as usize)
            }
            _ => None,
        });
        acks.sum()
    }

    #[tokio::test]
    async fn acks_that_wait_take_one_place() {
        let mut link = Link::new();
        let stream = link.open();
        link.messages();
        for round in 1..=3 {
            for _ in 0..10_000 {
                link.streams.data(1, b"x");
                stream.ack(1);
            }
            assert_eq!(link.rx.len(), 1, "round {round}");
            assert_eq!(acked(&mut link), 10_000, "round {round}");
        }
        assert_eq!(acked(&mut link), 0);
    }

    /// The agent's own window opens when an ack reaches it, so one that sends
    /// more before the ack has left the queue breaks the rules.
    #[tokio::test]
    async fn the_window_opens_when_the_ack_leaves_the_queue() {
        let mut link = Link::new();
        let stream = link.open();
        let chunk = vec![b'x'; STREAM_CHUNK];
        for _ in 0..3 {
            for _ in 0..STREAM_WINDOW / STREAM_CHUNK {
                link.streams.data(1, &chunk);
                assert_eq!(stream.next().await, StreamEvent::Data(chunk.clone().into()));
                stream.ack(STREAM_CHUNK);
            }
            assert_eq!(acked(&mut link), STREAM_WINDOW);
        }
        for _ in 0..STREAM_WINDOW / STREAM_CHUNK {
            link.streams.data(1, &chunk);
            stream.next().await;
            stream.ack(STREAM_CHUNK);
        }
        link.streams.data(1, b"x");
        let end = timeout(SOON, stream.next()).await.expect("not cut off");
        assert!(
            matches!(&end, StreamEvent::Closed { error: Some(e), .. } if e.code == PROTOCOL_ERROR),
            "{end:?}"
        );
        // The ack that was still queued is for nobody now.
        let left = link.messages();
        assert_eq!(left, [HubMsg::StreamClose { stream_id: 1 }]);
    }

    #[tokio::test]
    async fn no_ack_is_lost_while_the_total_is_taken() {
        const COUNT: usize = 100_000;
        let mut link = Link::new();
        let stream = link.open();
        let streams = link.streams.clone();
        let shown = std::thread::spawn(move || {
            for _ in 0..COUNT {
                streams.data(1, b"x");
                stream.ack(1);
            }
            stream
        });
        let mut total = 0;
        while !shown.is_finished() {
            total += acked(&mut link);
        }
        total += acked(&mut link);
        assert_eq!(total, COUNT);
        drop(shown.join().unwrap());
    }

    #[tokio::test]
    async fn an_ack_for_a_stream_that_has_just_closed_does_no_harm() {
        let mut link = Link::new();
        let (ended, dropped, other) = (link.open(), link.open(), link.open());
        link.messages();
        for stream in [&ended, &dropped, &other] {
            link.streams.data(stream.id, b"shown");
            stream.ack(5);
        }
        link.streams.closed(ended.id, Some(0), None);
        ended.ack(5);
        drop(dropped);
        let close = HubMsg::StreamClose { stream_id: 2 };
        let ack = HubMsg::StreamAck {
            stream_id: 3,
            bytes: 5,
        };
        assert_eq!(link.messages(), [ack, close]);
    }

    #[tokio::test]
    async fn small_chunks_are_merged() {
        let link = Link::new();
        let stream = link.open();
        link.streams.opened(1);
        let shown: Vec<u8> = (0..STREAM_WINDOW).map(|i| i as u8).collect();
        for byte in &shown {
            link.streams.data(1, &[*byte]);
        }
        link.streams.closed(1, Some(0), None);
        assert_eq!(stream.next().await, StreamEvent::Opened);
        let mut got = Vec::new();
        for _ in 0..STREAM_WINDOW / STREAM_CHUNK {
            match stream.next().await {
                StreamEvent::Data(bytes) => {
                    assert_eq!(bytes.len(), STREAM_CHUNK);
                    got.extend_from_slice(&bytes);
                }
                other => panic!("expected data, got {other:?}"),
            }
        }
        assert!(got == shown);
        let end = StreamEvent::Closed {
            code: Some(0),
            error: None,
        };
        assert_eq!(stream.next().await, end);
    }

    #[tokio::test]
    async fn an_id_is_not_used_twice_and_only_open_streams_are_closed() {
        let mut link = Link::new();
        let first = link.open();
        link.streams.closed(first.id, Some(0), None);
        // The agent closed it: no answer, and no ack for what it had sent.
        first.ack(1);
        drop(first);
        let second = link.open();
        // Late words about the first don't reach the second.
        link.streams.data(1, b"late");
        link.streams.closed(1, None, None);
        drop(second);
        let ids: Vec<_> = link
            .messages()
            .into_iter()
            .map(|msg| match msg {
                HubMsg::StreamOpen { stream_id, .. } => ("open", stream_id),
                HubMsg::StreamClose { stream_id } => ("close", stream_id),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(ids, [("open", 1), ("open", 2), ("close", 2)]);

        link.streams.lock().next_id = Some(u32::MAX);
        drop(link.open());
        let refused = link.streams.open("incus.exec", json!({})).err().unwrap();
        assert_eq!(refused.code, BUSY);
    }

    #[tokio::test]
    async fn a_lost_link_ends_its_streams_and_takes_no_more() {
        let link = Link::new();
        let stream = link.open();
        link.streams.data(stream.id, b"last words");
        link.streams.fail_all();
        assert_eq!(
            stream.next().await,
            StreamEvent::Data(Bytes::from_static(b"last words"))
        );
        for _ in 0..2 {
            assert_eq!(stream.next().await, host_offline().into());
        }
        let refused = link.streams.open("incus.exec", json!({}));
        assert_eq!(refused.err().unwrap(), host_offline());
        let Link {
            mut rx,
            _tx,
            streams,
        } = link;
        queued(&streams, &mut rx);
        drop(_tx);
        // The stream doesn't keep the link's queue open.
        assert!(rx.recv().await.is_none());
        assert_eq!(stream.input(b"x").await, Err(host_offline()));
    }
}
