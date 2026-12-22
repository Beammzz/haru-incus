//! Joins an app's socket and an agent stream until one of them ends.

use std::ops::RangeInclusive;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, close_code};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use protocol::RpcError;
use serde::{Deserialize, Serialize};
use tokio::time::{Instant, MissedTickBehavior, interval_at, timeout, timeout_at};

use crate::agents::rpc::error;
use crate::agents::streams::{AgentStream, StreamEvent};

/// Columns or rows of a terminal.
pub const SIZES: RangeInclusive<u16> = 1..=1000;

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
        Ended::Exit(_) | Ended::Error(_) => drain(socket).await,
        Ended::Idle => refuse(socket, &error("idle", "closed after 1 hour without typing")).await,
        Ended::ClientSilent | Ended::ClientClosed => {}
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
                stream.ack(len).await;
            }
            StreamEvent::Closed { code, error } => {
                let last = match &error {
                    Some(RpcError { code, message }) => ToApp::Error { code, message },
                    None => ToApp::Exit { code },
                };
                send_last(sink, last, limits.silence).await?;
                return Ok(error.map_or(Ended::Exit(code), Ended::Error));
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
            Ok(_) => return Ended::ClientClosed,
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
    let close = CloseFrame {
        code: close_code::NORMAL,
        reason: "".into(),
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
mod tests {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use protocol::{HubMsg, STREAM_WINDOW};
    use serde_json::json;
    use tokio::sync::mpsc;

    use super::*;
    use crate::agents::streams::{STREAM_OUTBOX, Streams, tests::queued};
    use crate::events::tests::Stuck;

    const HOUR: Duration = Duration::from_secs(3600);

    /// Relay a full window to a client that neither reads nor says anything.
    async fn relay_to_a_stuck_client(silence: Duration, idle: Option<Duration>) -> Ended {
        let (tx, mut rx) = mpsc::channel(STREAM_OUTBOX);
        let streams = Streams::new(&tx);
        let stream = streams.open("host.shell", json!({})).unwrap();
        streams.opened(1);
        streams.data(1, &[b'x'; STREAM_WINDOW]);
        let limits = Limits {
            ping_every: Duration::from_secs(20),
            silence,
            idle,
        };
        let ended = relay(&mut Stuck, stream, limits).await;
        // Nothing was acknowledged, and the program was ended.
        let sent = queued(&mut rx);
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

    /// A client that goes on typing until it has seen the Close.
    #[derive(Default)]
    struct Typing {
        got: Vec<Message>,
        keys_after_close: usize,
    }

    impl Stream for Typing {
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

    impl Sink<Message> for Typing {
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

    #[tokio::test(start_paused = true)]
    async fn what_is_typed_after_the_end_is_read_until_the_client_closes() {
        let (tx, _rx) = mpsc::channel(STREAM_OUTBOX);
        let streams = Streams::new(&tx);
        let stream = streams.open("incus.exec", json!({})).unwrap();
        streams.closed(1, Some(3), None);
        let limits = Limits {
            ping_every: Duration::from_secs(20),
            silence: Duration::from_secs(300),
            idle: None,
        };
        let mut client = Typing::default();
        let ended = relay(&mut client, stream, limits).await;
        assert_eq!(ended, Ended::Exit(Some(3)));
        assert_eq!(client.got[0], Message::text(r#"{"type":"exit","code":3}"#));
        assert_eq!(client.keys_after_close, 3);
    }
}
