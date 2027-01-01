//! Microsoft RD Gateway (`MS-TSGU`) WebSocket endpoint at
//! `/remoteDesktopGateway/`. Handles `RDG_OUT_DATA` + `Upgrade: websocket`
//! directly via `hyper::upgrade::on` and `tokio-tungstenite`, validates the
//! PAA token, and relays raw RDP bytes over an agent `tcp.forward` stream.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderValue, Response, StatusCode, header};
use axum::routing::any;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use hyper_util::rt::TokioIo;
use serde_json::json;
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::agents::streams::{AgentStream, StreamEvent};
use crate::app::AppState;
use crate::client_ip;
use crate::rdp::store::{ResolvedToken, RevokeEvent};
use crate::rdp::tsgu;
use crate::waiting::Place;

/// Maximum bytes wrapped in one `PKT_TYPE_DATA` packet (matches
/// `protocol::STREAM_CHUNK`, so each 16 KiB agent frame maps 1:1 to a single
/// MS-TSGU data packet while staying well under the 16-bit `cbDataLen` limit).
const MAX_DATA_CHUNK: usize = protocol::STREAM_CHUNK;
/// Maximum already-queued server→client bytes fed before flushing once (1/4 of
/// `protocol::STREAM_WINDOW`, keeping the agent pipeline full without stalling).
const MAX_FLUSH_BATCH: usize = 64 << 10;
/// Maximum buffered unread MS-TSGU bytes per connection.
const MAX_BUFFER_SIZE: usize = 2 * tsgu::MAX_PACKET_SIZE;
/// Time allowed for the MS-TSGU handshake before data relay begins.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// Time allowed for the agent to open the TCP connection to the instance.
const STREAM_OPEN_TIMEOUT: Duration = Duration::from_secs(15);
/// Time allowed for saying goodbye to a client that was refused.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/remoteDesktopGateway/", any(handle))
        .route("/remoteDesktopGateway", any(handle))
}

async fn handle(State(state): State<AppState>, req: Request) -> Response<Body> {
    if req.method().as_str() != "RDG_OUT_DATA" {
        return Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(header::ALLOW, "RDG_OUT_DATA")
            .body(Body::empty())
            .expect("valid response");
    }

    let is_ws = req
        .headers()
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let ws_key = req
        .headers()
        .get(header::SEC_WEBSOCKET_KEY)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let Some(ws_key) = ws_key.filter(|_| is_ws) else {
        return Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(Body::from("RD Gateway requires WebSocket upgrade"))
            .expect("valid response");
    };

    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let client = client_ip::resolve(peer, req.headers(), &state.config.trusted_proxies);

    if state.rdp.is_rate_limited(client, Instant::now()) {
        return Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .body(Body::empty())
            .expect("valid response");
    }

    let Some(place) = state.rdp.waiting.enter(client) else {
        return Response::builder()
            .status(StatusCode::SERVICE_UNAVAILABLE)
            .header(header::RETRY_AFTER, "30")
            .body(Body::empty())
            .expect("valid response");
    };

    let subprotocol = req
        .headers()
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| HeaderValue::from_str(s).ok());

    let accept = derive_accept_key(ws_key.as_bytes());
    let on_upgrade = hyper::upgrade::on(req);

    tokio::spawn(async move {
        let upgraded = tokio::time::timeout(HANDSHAKE_TIMEOUT, on_upgrade).await;
        let Ok(upgraded) = upgraded else {
            return;
        };
        match upgraded {
            Ok(upgraded) => {
                let mut cfg = WebSocketConfig::default();
                cfg.max_message_size = Some(tsgu::MAX_PACKET_SIZE);
                cfg.max_frame_size = Some(tsgu::MAX_PACKET_SIZE);
                let ws = WebSocketStream::from_raw_socket(
                    TokioIo::new(upgraded),
                    Role::Server,
                    Some(cfg),
                )
                .await;
                run_session(state, client, ws, place).await;
            }
            Err(e) => {
                tracing::debug!("rdp gateway upgrade failed for {client}: {e}");
            }
        }
    });

    let mut resp = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::UPGRADE, "websocket")
        .header(header::CONNECTION, "Upgrade")
        .header(header::SEC_WEBSOCKET_ACCEPT, accept);
    if let Some(proto) = subprotocol {
        resp = resp.header(header::SEC_WEBSOCKET_PROTOCOL, proto);
    }
    resp.body(Body::empty()).expect("valid 101 response")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Init,
    Handshake,
    TunnelCreated,
    TunnelAuthed,
}

async fn run_session<S>(state: AppState, client: IpAddr, mut ws: WebSocketStream<S>, place: Place)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut buf = Vec::new();
    let mut revokes = state.rdp.subscribe_revokes();

    let Ok(Some((resolved, stream))) = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        handshake(&state, client, &mut ws, &mut buf),
    )
    .await
    else {
        // A peer that doesn't read isn't waited for.
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, ws.close(None)).await;
        return;
    };
    // It has shown its token.
    drop(place);

    tracing::info!(
        client = %client,
        host = %resolved.host_id,
        project = %resolved.project,
        instance = %resolved.instance,
        port = resolved.port,
        "rdp gateway channel opened"
    );

    relay_channel(&state, ws, &mut buf, stream, &resolved, &mut revokes).await;

    tracing::info!(
        client = %client,
        host = %resolved.host_id,
        instance = %resolved.instance,
        "rdp gateway channel closed"
    );
}

async fn handshake<S>(
    state: &AppState,
    client: IpAddr,
    ws: &mut WebSocketStream<S>,
    buf: &mut Vec<u8>,
) -> Option<(ResolvedToken, AgentStream)>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut stage = Stage::Init;
    let mut resolved: Option<ResolvedToken> = None;

    loop {
        loop {
            let pkt = match tsgu::take_packet(buf) {
                Ok(Some(pkt)) => pkt,
                Ok(None) => break,
                Err(_) => return None,
            };
            match (stage, pkt.pkt_type) {
                (Stage::Init, tsgu::PKT_TYPE_HANDSHAKE_REQUEST) => {
                    let req = tsgu::parse_handshake_request(&pkt.body)?;
                    if req.ext_auth & tsgu::HTTP_EXTENDED_AUTH_PAA == 0 {
                        let _ = ws
                            .send(Message::Binary(
                                tsgu::encode_handshake_response(
                                    0,
                                    0,
                                    0,
                                    tsgu::E_PROXY_CAPABILITYMISMATCH,
                                )
                                .into(),
                            ))
                            .await;
                        return None;
                    }
                    ws.send(Message::Binary(
                        tsgu::encode_handshake_response(
                            req.major,
                            req.minor,
                            tsgu::HTTP_EXTENDED_AUTH_PAA,
                            tsgu::ERROR_SUCCESS,
                        )
                        .into(),
                    ))
                    .await
                    .ok()?;
                    stage = Stage::Handshake;
                }
                (Stage::Handshake, tsgu::PKT_TYPE_TUNNEL_CREATE) => {
                    if state.rdp.is_rate_limited(client, Instant::now()) {
                        let _ = ws
                            .send(Message::Binary(
                                tsgu::encode_tunnel_response(
                                    tsgu::E_PROXY_COOKIE_AUTHENTICATION_ACCESS_DENIED,
                                    1,
                                )
                                .into(),
                            ))
                            .await;
                        return None;
                    }
                    let cookie = tsgu::parse_tunnel_create_cookie(&pkt.body);
                    let now = state
                        .clock
                        .now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs() as i64;
                    let found = match cookie.as_deref() {
                        Some(tok) => state.rdp.resolve_token(&state.db, now, tok).await,
                        None => None,
                    };
                    let Some(tok) = found else {
                        state.rdp.record_failure(client, Instant::now());
                        let _ = ws
                            .send(Message::Binary(
                                tsgu::encode_tunnel_response(
                                    tsgu::E_PROXY_COOKIE_AUTHENTICATION_ACCESS_DENIED,
                                    1,
                                )
                                .into(),
                            ))
                            .await;
                        return None;
                    };
                    resolved = Some(tok);
                    ws.send(Message::Binary(
                        tsgu::encode_tunnel_response(tsgu::ERROR_SUCCESS, 1).into(),
                    ))
                    .await
                    .ok()?;
                    stage = Stage::TunnelCreated;
                }
                (Stage::TunnelCreated, tsgu::PKT_TYPE_TUNNEL_AUTH) => {
                    ws.send(Message::Binary(
                        tsgu::encode_tunnel_auth_response(tsgu::ERROR_SUCCESS).into(),
                    ))
                    .await
                    .ok()?;
                    stage = Stage::TunnelAuthed;
                }
                (Stage::TunnelAuthed, tsgu::PKT_TYPE_CHANNEL_CREATE) => {
                    let tok = resolved.take()?;
                    let req = tsgu::parse_channel_create(&pkt.body)?;
                    if !req.server.eq_ignore_ascii_case(&tok.target_hostname()) {
                        let _ = ws
                            .send(Message::Binary(
                                tsgu::encode_channel_response(tsgu::E_PROXY_RAP_ACCESSDENIED, 1)
                                    .into(),
                            ))
                            .await;
                        return None;
                    }
                    let mut args = json!({
                        "instance": tok.instance,
                        "port": tok.port,
                    });
                    if tok.project != "default" {
                        args["project"] = json!(tok.project);
                    }
                    let stream = match state
                        .registry
                        .open_stream(&tok.host_id, "tcp.forward", args)
                    {
                        Ok(s) => s,
                        Err(e) => {
                            tracing::warn!(
                                host = %tok.host_id,
                                instance = %tok.instance,
                                "rdp tcp.forward refused: {}",
                                e.message
                            );
                            let _ = ws
                                .send(Message::Binary(
                                    tsgu::encode_channel_response(tsgu::E_PROXY_INTERNALERROR, 1)
                                        .into(),
                                ))
                                .await;
                            return None;
                        }
                    };
                    match tokio::time::timeout(STREAM_OPEN_TIMEOUT, stream.next()).await {
                        Ok(StreamEvent::Opened) => {
                            ws.send(Message::Binary(
                                tsgu::encode_channel_response(tsgu::ERROR_SUCCESS, 1).into(),
                            ))
                            .await
                            .ok()?;
                            return Some((tok, stream));
                        }
                        Ok(StreamEvent::Closed { error, .. }) => {
                            tracing::warn!(
                                host = %tok.host_id,
                                instance = %tok.instance,
                                "rdp tcp.forward failed: {:?}",
                                error
                            );
                            let _ = ws
                                .send(Message::Binary(
                                    tsgu::encode_channel_response(tsgu::E_PROXY_INTERNALERROR, 1)
                                        .into(),
                                ))
                                .await;
                            return None;
                        }
                        _ => {
                            let _ = ws
                                .send(Message::Binary(
                                    tsgu::encode_channel_response(tsgu::E_PROXY_INTERNALERROR, 1)
                                        .into(),
                                ))
                                .await;
                            return None;
                        }
                    }
                }
                (_, tsgu::PKT_TYPE_KEEPALIVE) => {}
                _ => return None,
            }
        }

        match ws.next().await? {
            Ok(Message::Binary(data)) => {
                if buf.len().saturating_add(data.len()) > MAX_BUFFER_SIZE {
                    return None;
                }
                buf.extend_from_slice(&data);
            }
            Ok(Message::Ping(p)) => {
                ws.send(Message::Pong(p)).await.ok()?;
            }
            Ok(Message::Pong(_)) => {}
            _ => return None,
        }
    }
}

async fn relay_channel<W, E>(
    state: &AppState,
    ws: W,
    buf: &mut Vec<u8>,
    stream: AgentStream,
    resolved: &ResolvedToken,
    revokes: &mut broadcast::Receiver<RevokeEvent>,
) where
    W: Stream<Item = Result<Message, E>> + Sink<Message> + Unpin,
{
    let mut db_check = tokio::time::interval(state.session_check);
    db_check.tick().await;
    let watch_revoke = async {
        loop {
            tokio::select! {
                rev = revokes.recv() => {
                    match rev {
                        Ok(ev) if ev.matches(resolved) => return,
                        Err(broadcast::error::RecvError::Lagged(_)) => return,
                        _ => {}
                    }
                }
                _ = db_check.tick() => {
                    if !resolved.still_valid(&state.db, state.clock.now()).await {
                        return;
                    }
                }
            }
        }
    };

    relay_stream(ws, buf, stream, watch_revoke).await;
}

/// Full-duplex MS-TSGU data relay between `ws` and `stream` until either side
/// ends or `stop` resolves. Splitting `ws` into independent send and receive
/// halves ensures outgoing screen bursts never starve incoming mouse/keyboard
/// events or RDP frame acknowledgements.
async fn relay_stream<W, E>(
    ws: W,
    buf: &mut Vec<u8>,
    stream: AgentStream,
    stop: impl Future<Output = ()>,
) where
    W: Stream<Item = Result<Message, E>> + Sink<Message> + Unpin,
{
    let (mut ws_tx, mut ws_rx) = ws.split();
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<Message>(8);

    let send_close_resp = tokio::select! {
        () = stop => false,
        () = to_client(&mut ws_tx, &stream, &mut ctrl_rx) => false,
        close_resp = from_client(&mut ws_rx, buf, &stream, &ctrl_tx) => close_resp,
    };

    drop(stream);
    if send_close_resp {
        let _ = ws_tx
            .send(Message::Binary(
                tsgu::encode_close_channel_response(tsgu::ERROR_SUCCESS, 1).into(),
            ))
            .await;
    }
    let _ = ws_tx.close().await;
}

async fn to_client<K>(ws_tx: &mut K, stream: &AgentStream, ctrl_rx: &mut mpsc::Receiver<Message>)
where
    K: Sink<Message> + Unpin,
{
    loop {
        tokio::select! {
            Some(ctrl) = ctrl_rx.recv() => {
                if ws_tx.send(ctrl).await.is_err() {
                    return;
                }
            }
            ev = stream.next() => {
                match ev {
                    StreamEvent::Opened => {}
                    StreamEvent::Closed { .. } => return,
                    StreamEvent::Data(first) => {
                        if !feed_data(ws_tx, &first).await {
                            return;
                        }
                        let mut acked = first.len();
                        let mut closed = false;
                        while acked < MAX_FLUSH_BATCH {
                            match stream.try_next() {
                                Some(StreamEvent::Data(more)) => {
                                    if !feed_data(ws_tx, &more).await {
                                        return;
                                    }
                                    acked += more.len();
                                }
                                Some(StreamEvent::Opened) => {}
                                Some(StreamEvent::Closed { .. }) => {
                                    closed = true;
                                    break;
                                }
                                None => break,
                            }
                        }
                        while let Ok(ctrl) = ctrl_rx.try_recv() {
                            if ws_tx.feed(ctrl).await.is_err() {
                                return;
                            }
                        }
                        if ws_tx.flush().await.is_err() {
                            return;
                        }
                        stream.ack(acked);
                        if closed {
                            return;
                        }
                    }
                }
            }
        }
    }
}

async fn feed_data<K>(ws_tx: &mut K, bytes: &[u8]) -> bool
where
    K: Sink<Message> + Unpin,
{
    for chunk in bytes.chunks(MAX_DATA_CHUNK) {
        let pkt = tsgu::encode_data(chunk);
        if ws_tx.feed(Message::Binary(pkt.into())).await.is_err() {
            return false;
        }
    }
    true
}

enum ClientAction {
    Continue(usize),
    CloseChannel,
    Stop,
}

async fn process_client_slice(slice: &[u8], stream: &AgentStream) -> ClientAction {
    let mut offset = 0;
    let mut first: Option<&[u8]> = None;
    let mut coalesced = Vec::new();
    let mut close_channel = false;

    loop {
        match tsgu::peek_packet(&slice[offset..]) {
            Ok(Some(pkt)) => {
                offset += pkt.size;
                match pkt.pkt_type {
                    tsgu::PKT_TYPE_DATA => {
                        if let Some(payload) = tsgu::parse_data_payload(pkt.body)
                            && !payload.is_empty()
                        {
                            if !coalesced.is_empty() {
                                coalesced.extend_from_slice(payload);
                            } else if let Some(prev) = first.take() {
                                coalesced.reserve(prev.len() + payload.len());
                                coalesced.extend_from_slice(prev);
                                coalesced.extend_from_slice(payload);
                            } else {
                                first = Some(payload);
                            }
                        }
                    }
                    tsgu::PKT_TYPE_KEEPALIVE => {}
                    tsgu::PKT_TYPE_CLOSE_CHANNEL => {
                        close_channel = true;
                        break;
                    }
                    _ => return ClientAction::Stop,
                }
            }
            Ok(None) => break,
            Err(_) => return ClientAction::Stop,
        }
    }

    if !coalesced.is_empty() {
        if stream.input(&coalesced).await.is_err() {
            return ClientAction::Stop;
        }
    } else if let Some(payload) = first
        && stream.input(payload).await.is_err()
    {
        return ClientAction::Stop;
    }

    if close_channel {
        ClientAction::CloseChannel
    } else {
        ClientAction::Continue(offset)
    }
}

/// Returns `true` when the client sent `PKT_TYPE_CLOSE_CHANNEL` and expects
/// `PKT_TYPE_CLOSE_CHANNEL_RESPONSE`.
async fn from_client<R, E>(
    ws_rx: &mut R,
    buf: &mut Vec<u8>,
    stream: &AgentStream,
    ctrl_tx: &mpsc::Sender<Message>,
) -> bool
where
    R: Stream<Item = Result<Message, E>> + Unpin,
{
    if !buf.is_empty() {
        match process_client_slice(buf, stream).await {
            ClientAction::Continue(consumed) => compact_buf(buf, consumed),
            ClientAction::CloseChannel => return true,
            ClientAction::Stop => return false,
        }
    }

    loop {
        match ws_rx.next().await {
            Some(Ok(Message::Binary(data))) => {
                if buf.is_empty() {
                    if data.len() > MAX_BUFFER_SIZE {
                        return false;
                    }
                    match process_client_slice(&data, stream).await {
                        ClientAction::Continue(consumed) => {
                            if consumed < data.len() {
                                buf.extend_from_slice(&data[consumed..]);
                            }
                        }
                        ClientAction::CloseChannel => return true,
                        ClientAction::Stop => return false,
                    }
                } else {
                    if buf.len().saturating_add(data.len()) > MAX_BUFFER_SIZE {
                        return false;
                    }
                    buf.extend_from_slice(&data);
                    match process_client_slice(buf, stream).await {
                        ClientAction::Continue(consumed) => compact_buf(buf, consumed),
                        ClientAction::CloseChannel => return true,
                        ClientAction::Stop => return false,
                    }
                }
            }
            Some(Ok(Message::Ping(p))) => {
                let _ = ctrl_tx.try_send(Message::Pong(p));
            }
            Some(Ok(Message::Pong(_))) => {}
            _ => return false,
        }
    }
}

fn compact_buf(buf: &mut Vec<u8>, consumed: usize) {
    if consumed == buf.len() {
        buf.clear();
    } else if consumed > 0 {
        buf.drain(..consumed);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};

    use protocol::{HubMsg, STREAM_CHUNK};

    use super::*;
    use crate::agents::streams::tests::Link;

    #[derive(Default)]
    struct MockWsState {
        inbound: VecDeque<Message>,
        inbound_closed: bool,
        rx_waker: Option<Waker>,
        sent: Vec<Message>,
        flushes: usize,
        block_flush: bool,
        flush_waker: Option<Waker>,
    }

    struct MockWs {
        state: Arc<Mutex<MockWsState>>,
    }

    impl Stream for MockWs {
        type Item = Result<Message, ()>;

        fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            let mut st = self.state.lock().unwrap();
            if let Some(msg) = st.inbound.pop_front() {
                return Poll::Ready(Some(Ok(msg)));
            }
            if st.inbound_closed {
                return Poll::Ready(None);
            }
            st.rx_waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }

    impl Sink<Message> for MockWs {
        type Error = ();

        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn start_send(self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
            self.state.lock().unwrap().sent.push(item);
            Ok(())
        }

        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            let mut st = self.state.lock().unwrap();
            if st.block_flush {
                st.flush_waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            st.flushes += 1;
            Poll::Ready(Ok(()))
        }

        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn batches_queued_output_into_16k_packets_and_single_flush() {
        let mut link = Link::new();
        let stream = link.open();
        link.queued(); // drain StreamOpen

        let chunk = vec![0xAB; STREAM_CHUNK];
        for _ in 0..4 {
            link.streams.data(1, &chunk);
        }
        link.streams.closed(1, Some(0), None);

        let ws_state = Arc::new(Mutex::new(MockWsState::default()));
        let ws = MockWs {
            state: ws_state.clone(),
        };
        let mut buf = Vec::new();
        relay_stream(ws, &mut buf, stream, std::future::pending()).await;

        let st = ws_state.lock().unwrap();
        assert_eq!(
            st.sent.len(),
            4,
            "expected 1 PKT_TYPE_DATA per 16 KiB chunk"
        );
        assert_eq!(st.flushes, 1, "expected 1 flush for the 64 KiB batch");
        for msg in &st.sent {
            let Message::Binary(raw) = msg else {
                panic!("expected binary TSGU frame");
            };
            let pkt = tsgu::peek_packet(raw).unwrap().unwrap();
            assert_eq!(pkt.pkt_type, tsgu::PKT_TYPE_DATA);
            assert_eq!(pkt.size, raw.len());
            assert_eq!(
                tsgu::parse_data_payload(pkt.body).unwrap(),
                chunk.as_slice()
            );
        }
    }

    /// The agent sends no more than its window until the hub acks, so what the
    /// client has taken must be acked, all of it and once.
    #[tokio::test]
    async fn acks_what_the_client_took() {
        let mut link = Link::new();
        let stream = link.open();
        link.queued(); // drain StreamOpen
        for size in [STREAM_CHUNK, STREAM_CHUNK, 5] {
            link.streams.data(1, &vec![0xAB; size]);
        }
        let ws_state = Arc::new(Mutex::new(MockWsState::default()));
        let ws = MockWs {
            state: ws_state.clone(),
        };
        let task = tokio::spawn(async move {
            relay_stream(ws, &mut Vec::new(), stream, std::future::pending()).await;
        });
        let mut acked = 0;
        for _ in 0..20 {
            tokio::task::yield_now().await;
            for msg in link.messages() {
                match msg {
                    HubMsg::StreamAck {
                        stream_id: 1,
                        bytes,
                    } => acked += bytes as usize,
                    other => panic!("unexpected {other:?}"),
                }
            }
        }
        assert_eq!(acked, 2 * STREAM_CHUNK + 5);
        assert_eq!(ws_state.lock().unwrap().sent.len(), 3);
        task.abort();
    }

    #[tokio::test]
    async fn client_input_is_not_starved_while_outbound_flush_blocks() {
        let mut link = Link::new();
        let stream = link.open();
        link.queued(); // drain StreamOpen

        // Queue server->client data and block outbound flush to simulate a slow/saturated link.
        link.streams.data(1, &vec![0x11; STREAM_CHUNK]);
        let ws_state = Arc::new(Mutex::new(MockWsState {
            block_flush: true,
            ..Default::default()
        }));
        let ws = MockWs {
            state: ws_state.clone(),
        };

        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let mut buf = Vec::new();
            relay_stream(ws, &mut buf, stream, async {
                let _ = stop_rx.await;
            })
            .await;
        });

        // Give to_client a turn to hit the blocked flush.
        tokio::task::yield_now().await;

        // Send a client PKT_TYPE_DATA (mouse/keyboard/RDP ACK) while outbound flush is stalled.
        {
            let mut st = ws_state.lock().unwrap();
            st.inbound
                .push_back(Message::Binary(tsgu::encode_data(b"mouse-click").into()));
            if let Some(w) = st.rx_waker.take() {
                w.wake();
            }
        }

        // Client input must reach the agent link even though ws_tx.flush() is still Pending.
        let mut got_input = false;
        for _ in 0..20 {
            for msg in link.queued() {
                if let axum::extract::ws::Message::Binary(raw) = msg
                    && let Ok((1, payload)) = protocol::frame::decode(&raw)
                    && payload == b"mouse-click"
                {
                    got_input = true;
                }
            }
            if got_input {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            got_input,
            "client input was starved by blocked outbound flush"
        );

        let _ = stop_tx.send(());
        task.await.unwrap();
    }

    #[tokio::test]
    async fn coalesces_fragmented_client_packets_and_answers_close_channel() {
        let mut link = Link::new();
        let stream = link.open();
        link.queued(); // drain StreamOpen

        let mut wire = Vec::new();
        wire.extend_from_slice(&tsgu::encode_data(b"hello "));
        wire.extend_from_slice(&tsgu::encode_data(b"rdp"));
        wire.extend_from_slice(&tsgu::encode_packet(tsgu::PKT_TYPE_CLOSE_CHANNEL, &[]));

        let split_at = 7;
        let ws_state = Arc::new(Mutex::new(MockWsState::default()));
        {
            let mut st = ws_state.lock().unwrap();
            st.inbound
                .push_back(Message::Binary(wire[..split_at].to_vec().into()));
            st.inbound
                .push_back(Message::Binary(wire[split_at..].to_vec().into()));
            st.inbound_closed = true;
        }
        let ws = MockWs {
            state: ws_state.clone(),
        };
        let mut buf = Vec::new();
        relay_stream(ws, &mut buf, stream, std::future::pending()).await;

        let mut forwarded = Vec::new();
        let mut closed = false;
        for msg in link.queued() {
            match msg {
                axum::extract::ws::Message::Binary(raw) => {
                    let (id, payload) = protocol::frame::decode(&raw).unwrap();
                    assert_eq!(id, 1);
                    forwarded.extend_from_slice(payload);
                }
                axum::extract::ws::Message::Text(t) => {
                    if matches!(
                        serde_json::from_str::<HubMsg>(&t),
                        Ok(HubMsg::StreamClose { stream_id: 1 })
                    ) {
                        closed = true;
                    }
                }
                _ => {}
            }
        }
        assert_eq!(forwarded, b"hello rdp");
        assert!(closed);

        let st = ws_state.lock().unwrap();
        assert_eq!(st.sent.len(), 1);
        let Message::Binary(resp) = &st.sent[0] else {
            panic!("expected close channel response");
        };
        let pkt = tsgu::peek_packet(resp).unwrap().unwrap();
        assert_eq!(pkt.pkt_type, tsgu::PKT_TYPE_CLOSE_CHANNEL_RESPONSE);
    }
}
