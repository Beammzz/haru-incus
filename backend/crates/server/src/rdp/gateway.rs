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
use futures_util::{SinkExt, StreamExt};
use hyper_util::rt::TokioIo;
use serde_json::json;
use tokio::sync::broadcast;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::agents::streams::{AgentStream, StreamEvent};
use crate::app::AppState;
use crate::client_ip;
use crate::rdp::store::{self, ResolvedToken, RevokeEvent};
use crate::rdp::tsgu;

/// Maximum bytes wrapped in one `PKT_TYPE_DATA` packet (matches `rdpgw`).
const MAX_DATA_CHUNK: usize = 4086;
/// Maximum buffered unread MS-TSGU bytes per connection.
const MAX_BUFFER_SIZE: usize = 2 * tsgu::MAX_PACKET_SIZE;
/// Time allowed for the MS-TSGU handshake before data relay begins.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// Time allowed for the agent to open the TCP connection to the instance.
const STREAM_OPEN_TIMEOUT: Duration = Duration::from_secs(15);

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
        match on_upgrade.await {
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
                run_session(state, client, ws).await;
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

async fn run_session<S>(state: AppState, client: IpAddr, mut ws: WebSocketStream<S>)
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
        let _ = ws.close(None).await;
        return;
    };

    tracing::info!(
        client = %client,
        host = %resolved.host_id,
        project = %resolved.project,
        instance = %resolved.instance,
        port = resolved.port,
        "rdp gateway channel opened"
    );

    relay_channel(&state, &mut ws, &mut buf, stream, &resolved, &mut revokes).await;
    let _ = ws.close(None).await;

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

async fn relay_channel<S>(
    state: &AppState,
    ws: &mut WebSocketStream<S>,
    buf: &mut Vec<u8>,
    stream: AgentStream,
    resolved: &ResolvedToken,
    revokes: &mut broadcast::Receiver<RevokeEvent>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut db_check = tokio::time::interval(state.session_check);
    db_check.tick().await;

    loop {
        // Drain any complete packets already buffered from the handshake read.
        loop {
            match tsgu::take_packet(buf) {
                Ok(Some(pkt)) => match pkt.pkt_type {
                    tsgu::PKT_TYPE_DATA => {
                        if let Some(payload) = tsgu::parse_data_payload(&pkt.body)
                            && stream.input(payload).await.is_err()
                        {
                            return;
                        }
                    }
                    tsgu::PKT_TYPE_KEEPALIVE => {}
                    tsgu::PKT_TYPE_CLOSE_CHANNEL => {
                        let _ = ws
                            .send(Message::Binary(
                                tsgu::encode_close_channel_response(tsgu::ERROR_SUCCESS, 1).into(),
                            ))
                            .await;
                        return;
                    }
                    _ => return,
                },
                Ok(None) => break,
                Err(_) => return,
            }
        }

        tokio::select! {
            biased;
            rev = revokes.recv() => {
                match rev {
                    Ok(ev) if ev.matches(resolved) => return,
                    Err(broadcast::error::RecvError::Lagged(_)) => return,
                    _ => {}
                }
            }
            _ = db_check.tick(), if resolved.saved_id.is_some() => {
                if let Some(id) = resolved.saved_id
                    && !store::token_still_valid(&state.db, id).await
                {
                    return;
                }
            }
            ev = stream.next() => {
                match ev {
                    StreamEvent::Data(bytes) => {
                        for chunk in bytes.chunks(MAX_DATA_CHUNK) {
                            let pkt = tsgu::encode_data(chunk);
                            if ws.send(Message::Binary(pkt.into())).await.is_err() {
                                return;
                            }
                        }
                        stream.ack(bytes.len());
                    }
                    StreamEvent::Closed { .. } => return,
                    StreamEvent::Opened => {}
                }
            }
            msg = ws.next() => {
                match msg {
                    Some(Ok(Message::Binary(data))) => {
                        if buf.len().saturating_add(data.len()) > MAX_BUFFER_SIZE {
                            return;
                        }
                        buf.extend_from_slice(&data);
                    }
                    Some(Ok(Message::Ping(p))) => {
                        if ws.send(Message::Pong(p)).await.is_err() {
                            return;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    _ => return,
                }
            }
        }
    }
}
