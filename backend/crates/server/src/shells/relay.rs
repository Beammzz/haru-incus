//! Joins an app's socket and an agent stream until one of them ends.

use std::ops::RangeInclusive;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, close_code};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use protocol::RpcError;
use serde::{Deserialize, Serialize};
use tokio::time::{Instant, MissedTickBehavior, interval_at, timeout, timeout_at};

use crate::agents::registry::AGENT_TOO_OLD;
use crate::agents::rpc::{self, error};
use crate::agents::streams::{AgentStream, StreamEvent};

/// Columns or rows of a terminal.
pub const SIZES: RangeInclusive<u16> = 1..=1000;

/// The largest message an app may send; a larger one ends the shell.
pub const MAX_CLIENT_MESSAGE: usize = 64 << 10;

/// How long the client gets to take the last message and answer the Close.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// When a shell ends by itself.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// How often the client is pinged.
    pub ping_every: Duration,
    /// Nothing from the client for this long, not even a pong, or one send
    /// stuck for as long.
    pub silence: Duration,
    /// No typing for this long.
    pub idle: Option<Duration>,
}

/// Why a shell ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Ended {
    /// The program ended, with its exit code if there is one.
    Exit(Option<i32>),
    /// The agent or the link ended it.
    Error(RpcError),
    /// [`Limits::idle`].
    Idle,
    /// [`Limits::silence`].
    ClientSilent,
    ClientClosed,
    /// A message over [`MAX_CLIENT_MESSAGE`].
    TooLarge,
}

/// Text messages to the app.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ToApp<'a> {
    Opened,
    Exit { code: Option<i32> },
    Error { code: &'a str, message: &'a str },
}

impl ToApp<'_> {
    fn message(&self) -> Message {
        Message::text(serde_json::to_string(self).expect("messages serialize"))
    }
}

/// Text messages from the app; any other is ignored.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum FromApp {
    Resize { cols: u16, rows: u16 },
}

/// Relay until the program, the link, the client or a limit ends it, then tell
/// the client why and close with `1000`. Dropping the future ends the program.
pub async fn relay<S>(socket: &mut S, stream: AgentStream, limits: Limits) -> Ended
where
    S: Stream<Item = Result<Message, axum::Error>> + Sink<Message> + Unpin,
{
    let ended = {
        let (mut sink, mut source) = (&mut *socket).split();
        // Side by side, so a stuck send stops neither input nor the clocks.
        tokio::select! {
            ended = to_app(&mut sink, &stream, limits) => ended.unwrap_or_else(|ended| ended),
            ended = from_app(&mut source, &stream, limits) => ended,
        }
    };
    // The program must not wait for the farewell.
    drop(stream);
    match &ended {
        // Also sends the answer to the client's own Close.
        Ended::Exit(_) | Ended::Error(_) | Ended::ClientClosed => drain(socket).await,
        Ended::Idle => {
            let idle = limits.idle.unwrap_or_default();
            let message = format!("closed after {} without typing", in_words(idle));
            refuse(socket, &error("idle", message)).await;
        }
        Ended::TooLarge => {
            let reason = "message over 64 KiB";
            // Nothing more can be read, so there is no waiting for an answer.
            let _ = send_close(socket, close_code::SIZE, reason, CLOSE_TIMEOUT).await;
        }
        Ended::ClientSilent => {}
    }
    ended
}

/// Tell the client why there is no shell (any more) and close with `1000`.
pub async fn refuse<S>(socket: &mut S, error: &RpcError)
where
    S: Stream<Item = Result<Message, axum::Error>> + Sink<Message> + Unpin,
{
    let last = ToApp::Error {
        code: &error.code,
        message: &error.message,
    };
    if send_last(socket, last, CLOSE_TIMEOUT).await.is_ok() {
        drain(socket).await;
    }
}

/// `1 hour`, `90 minutes`, `2 seconds`: the largest unit that fits.
fn in_words(time: Duration) -> String {
    let secs = time.as_secs_f64();
    let (count, unit) = match secs {
        s if s >= 3600.0 && s % 3600.0 == 0.0 => (s / 3600.0, "hour"),
        s if s >= 60.0 && s % 60.0 == 0.0 => (s / 60.0, "minute"),
        s => (s, "second"),
    };
    let plural = if count == 1.0 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

/// Send output, pings and the end. `Err` if the client doesn't take them.
async fn to_app<K>(sink: &mut K, stream: &AgentStream, limits: Limits) -> Result<Ended, Ended>
where
    K: Sink<Message> + Unpin,
{
    let mut ping = interval_at(Instant::now() + limits.ping_every, limits.ping_every);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let event = tokio::select! {
            event = stream.next() => event,
            _ = ping.tick() => {
                send(sink, Message::Ping(Vec::new().into()), limits.silence).await?;
                continue;
            }
        };
        match event {
            StreamEvent::Opened => send(sink, ToApp::Opened.message(), limits.silence).await?,
            StreamEvent::Data(bytes) => {
                let len = bytes.len();
                send(sink, Message::Binary(bytes), limits.silence).await?;
                // Only now, so a slow client slows down the program.
                stream.ack(len);
            }
            StreamEvent::Closed { code, error } => {
                let ended = error.map(|e| match e.code.as_str() {
                    // An agent from before the VM screen.
                    "unknown_kind" => {
                        rpc::error(AGENT_TOO_OLD, "update HaruIncus on this host first")
                    }
                    _ => e,
                });
                let last = match &ended {
                    Some(RpcError { code, message }) => ToApp::Error { code, message },
                    None => ToApp::Exit { code },
                };
                send_last(sink, last, limits.silence).await?;
                return Ok(ended.map_or(Ended::Exit(code), Ended::Error));
            }
        }
    }
}

/// Pass on input and sizes until the client is gone, silent or idle.
async fn from_app<R>(source: &mut R, stream: &AgentStream, limits: Limits) -> Ended
where
    R: Stream<Item = Result<Message, axum::Error>> + Unpin,
{
    let mut typed = Instant::now();
    loop {
        let silent_at = Instant::now() + limits.silence;
        let idle_at = limits.idle.map(|idle| typed + idle);
        let until = idle_at.map_or(silent_at, |at| at.min(silent_at));
        let frame = match timeout_at(until, source.next()).await {
            Ok(Some(Ok(frame))) => frame,
            Ok(Some(Err(e))) => return read_failed(e),
            Ok(None) => return Ended::ClientClosed,
            Err(_) if idle_at == Some(until) => return Ended::Idle,
            Err(_) => return Ended::ClientSilent,
        };
        match frame {
            Message::Binary(bytes) => {
                typed = Instant::now();
                // Fails if the link is lost; the stream's end is on its way.
                let _ = stream.input(&bytes).await;
            }
            Message::Text(text) => {
                if let Ok(FromApp::Resize { cols, rows }) = serde_json::from_str(&text)
                    && SIZES.contains(&cols)
                    && SIZES.contains(&rows)
                {
                    stream.resize(cols, rows).await;
                }
            }
            Message::Close(_) => return Ended::ClientClosed,
            Message::Ping(_) | Message::Pong(_) => {}
        }
    }
}

fn read_failed(error: axum::Error) -> Ended {
    match error.into_inner().downcast_ref() {
        Some(tungstenite::Error::Capacity(_)) => Ended::TooLarge,
        _ => Ended::ClientClosed,
    }
}

async fn send<K>(sink: &mut K, message: Message, limit: Duration) -> Result<(), Ended>
where
    K: Sink<Message> + Unpin,
{
    match timeout(limit, sink.send(message)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(Ended::ClientClosed),
        Err(_) => Err(Ended::ClientSilent),
    }
}

async fn send_last<K>(sink: &mut K, last: ToApp<'_>, limit: Duration) -> Result<(), Ended>
where
    K: Sink<Message> + Unpin,
{
    send(sink, last.message(), limit).await?;
    send_close(sink, close_code::NORMAL, "", limit).await
}

async fn send_close<K>(
    sink: &mut K,
    code: u16,
    reason: &'static str,
    limit: Duration,
) -> Result<(), Ended>
where
    K: Sink<Message> + Unpin,
{
    let close = CloseFrame {
        code,
        reason: reason.into(),
    };
    send(sink, Message::Close(Some(close)), limit).await
}

/// Read until the client has answered the Close. Dropping a socket with unread
/// input resets the connection, which can cost the client the last message.
async fn drain<R>(source: &mut R)
where
    R: Stream<Item = Result<Message, axum::Error>> + Unpin,
{
    let _ = timeout(CLOSE_TIMEOUT, async {
        while let Some(Ok(_)) = source.next().await {}
    })
    .await;
}

#[cfg(test)]
pub(crate) mod tests {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use protocol::{HubMsg, STREAM_WINDOW};

    use super::*;
    use crate::agents::rpc::HOST_OFFLINE;
    use crate::agents::streams::tests::Link;
    use crate::events::tests::Stuck;

    const HOUR: Duration = Duration::from_secs(3600);

    /// Relay a full window to a client that neither reads nor says anything.
    async fn relay_to_a_stuck_client(silence: Duration, idle: Option<Duration>) -> Ended {
        let mut link = Link::new();
        let stream = link.open();
        link.streams.opened(1);
        link.streams.data(1, &[b'x'; STREAM_WINDOW]);
        let limits = Limits {
            ping_every: Duration::from_secs(20),
            silence,
            idle,
        };
        let ended = relay(&mut Stuck, stream, limits).await;
        // Nothing was acknowledged, and the program was ended.
        let sent = link.messages();
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert_eq!(sent[1], HubMsg::StreamClose { stream_id: 1 });
        ended
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_does_not_read_is_kept_for_the_silence_limit() {
        let started = Instant::now();
        let silence = Duration::from_secs(300);
        let ended = relay_to_a_stuck_client(silence, None).await;
        assert_eq!(ended, Ended::ClientSilent);
        assert_eq!(started.elapsed().as_secs(), 300);
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_shell_ends_although_a_send_is_stuck() {
        let started = Instant::now();
        let ended = relay_to_a_stuck_client(2 * HOUR, Some(HOUR)).await;
        assert_eq!(ended, Ended::Idle);
        // With the time the client gets for the message.
        assert_eq!(started.elapsed(), HOUR + CLOSE_TIMEOUT);
    }

    /// A client that takes everything. It says nothing until it has seen the
    /// Close, but was still typing then.
    #[derive(Default)]
    pub(crate) struct Reader {
        pub(crate) got: Vec<Message>,
        keys_after_close: usize,
    }

    impl Stream for Reader {
        type Item = Result<Message, axum::Error>;
        fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            if !matches!(self.got.last(), Some(Message::Close(_))) {
                return Poll::Pending;
            }
            if self.keys_after_close == 3 {
                return Poll::Ready(None);
            }
            self.keys_after_close += 1;
            Poll::Ready(Some(Ok(Message::binary(&b"k"[..]))))
        }
    }

    impl Sink<Message> for Reader {
        type Error = axum::Error;
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
        fn start_send(mut self: Pin<&mut Self>, msg: Message) -> Result<(), Self::Error> {
            self.got.push(msg);
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
    }

    fn limits(idle: Option<Duration>) -> Limits {
        Limits {
            ping_every: Duration::from_secs(20),
            silence: 10 * HOUR,
            idle,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn what_is_typed_after_the_end_is_read_until_the_client_closes() {
        let link = Link::new();
        let stream = link.open();
        link.streams.closed(1, Some(3), None);
        let mut client = Reader::default();
        let ended = relay(&mut client, stream, limits(None)).await;
        assert_eq!(ended, Ended::Exit(Some(3)));
        assert_eq!(client.got[0], Message::text(r#"{"type":"exit","code":3}"#));
        assert_eq!(client.keys_after_close, 3);
    }

    /// The link's task takes nothing from its queue, stuck in a send.
    #[tokio::test]
    async fn a_lost_link_is_told_at_once_although_its_queue_is_full() {
        let link = Link::new();
        let mut streams = link.fill();
        let shown = STREAM_WINDOW / 2;
        link.streams.data(1, &vec![b'x'; shown]);
        let mut client = Reader::default();
        let relayed = relay(&mut client, streams.remove(0), limits(None));
        let lose = async {
            // The relay is at the ack by now.
            tokio::time::sleep(Duration::from_millis(100)).await;
            link.streams.fail_all();
        };
        let both = async { tokio::join!(relayed, lose).0 };
        let ended = timeout(Duration::from_secs(1), both)
            .await
            .expect("still waiting for room");
        assert!(matches!(ended, Ended::Error(e) if e.code == HOST_OFFLINE));
        assert_eq!(client.got[0].clone().into_data().len(), shown);
        assert!(client.got[1].to_text().unwrap().contains(HOST_OFFLINE));
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_client_is_told_how_long_it_was() {
        for (idle, time) in [
            (HOUR, "1 hour"),
            (2 * HOUR, "2 hours"),
            (Duration::from_secs(60), "1 minute"),
            (Duration::from_secs(5400), "90 minutes"),
            (Duration::from_secs(90), "90 seconds"),
            (Duration::from_millis(500), "0.5 seconds"),
        ] {
            let link = Link::new();
            let mut client = Reader::default();
            let ended = relay(&mut client, link.open(), limits(Some(idle))).await;
            assert_eq!(ended, Ended::Idle);
            let said = client.got.iter().find_map(|m| match m {
                Message::Text(text) => Some(text.as_str()),
                _ => None,
            });
            let want = format!(
                r#"{{"type":"error","code":"idle","message":"closed after {time} without typing"}}"#
            );
            assert_eq!(said, Some(want.as_str()));
        }
    }
}
