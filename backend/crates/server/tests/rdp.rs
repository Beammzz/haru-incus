//! The RD Gateway and its tokens: who may make one, what one opens, and what
//! ends it. A hand-rolled RDP client on a real socket, and a hand-rolled agent.

use std::net::SocketAddr;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use futures_util::{SinkExt, StreamExt};
use protocol::{AgentMsg, HubMsg};
use serde_json::{Value, json};
use server::auth::session;
use server::clock::Clock;
use server::rdp::{store, tsgu};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::Role;

mod common;

use common::hub::{Hub, TestAgent, logout, res_ok, serve};
use common::tls::AgentCert;

/// Longer than a session stays fresh.
const STALE: Duration = Duration::from_secs(11 * 60);
const DAY: i64 = 24 * 3600;

struct Setup {
    hub: Hub,
    addr: SocketAddr,
    base: String,
    /// The kind and arguments of every stream that the agent was asked for.
    streams: mpsc::UnboundedReceiver<(String, Value)>,
}

/// An agent whose every instance speaks RDP, and echoes what it is sent.
async fn answer(mut agent: TestAgent, streams: mpsc::UnboundedSender<(String, Value)>) {
    while let Some(msg) = agent.ws.next().await {
        match msg {
            Ok(Message::Text(text)) => match serde_json::from_str(&text).unwrap() {
                HubMsg::Req { id, op, .. } if op == "tcp.probe_rdp" => {
                    agent.send(&res_ok(id, json!({"ok": true}))).await;
                }
                HubMsg::Req { id, .. } => {
                    let missing = json!({"type": "error", "error": "no", "error_code": 404});
                    let data = json!({"status": 404, "body": missing});
                    agent.send(&res_ok(id, data)).await;
                }
                HubMsg::StreamOpen {
                    stream_id,
                    kind,
                    args,
                } => {
                    streams.send((kind, args)).unwrap();
                    agent.send(&AgentMsg::StreamOpened { stream_id }).await;
                }
                _ => {}
            },
            Ok(Message::Binary(frame)) => {
                let (id, bytes) = protocol::frame::decode(&frame).unwrap();
                let bytes = bytes.to_vec();
                agent.binary(id, &bytes).await;
            }
            Ok(_) => {}
            Err(_) => return,
        }
    }
}

async fn setup() -> Setup {
    let mut hub = Hub::new().await;
    hub.state.session_check = Duration::from_millis(50);
    let cert = AgentCert::new();
    let host = hub.host("homelab", Some(&cert)).await;
    let agent = hub.agent(&host, &cert).await;
    let (tx, streams) = mpsc::unbounded_channel();
    tokio::spawn(answer(agent, tx));
    Setup {
        addr: serve(&hub).await,
        hub,
        base: format!("/api/v1/hosts/{host}/instances/win/rdp"),
        streams,
    }
}

/// What a `.rdp` file holds of `key`.
fn field(reply: &Value, key: &str) -> String {
    let file = reply["rdp_file"].as_str().unwrap();
    let line = file.lines().find_map(|line| line.strip_prefix(key));
    line.unwrap_or_else(|| panic!("no {key} in {file}"))
        .to_owned()
}

/// The token and the target of a `.rdp` file.
struct File {
    token: String,
    target: String,
}

impl File {
    fn of(reply: &Value) -> File {
        let address = field(reply, "full address:s:");
        File {
            token: field(reply, "gatewayaccesstoken:s:"),
            target: address.split_once(':').unwrap().0.to_owned(),
        }
    }
}

impl Setup {
    async fn quick(&self) -> File {
        let (status, reply) = self
            .hub
            .post(&format!("{}/connect", self.base), json!({}))
            .await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        File::of(&reply)
    }

    async fn save(&self, body: Value) -> (StatusCode, Value) {
        self.hub.post(&format!("{}/tokens", self.base), body).await
    }

    async fn saved(&self, body: Value) -> (i64, File) {
        let (status, reply) = self.save(body).await;
        assert_eq!(status, StatusCode::CREATED, "{reply}");
        (reply["token"]["id"].as_i64().unwrap(), File::of(&reply))
    }

    async fn tokens(&self) -> usize {
        let (status, list) = self.hub.get(&format!("{}/tokens", self.base)).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        list.as_array().unwrap().len()
    }

    /// Connect as an RDP client does with `file`.
    async fn connect(&self, file: &File) -> Result<Client, u32> {
        let mut client = Client::new(self.addr).await;
        client.tunnel(&file.token).await?;
        client.channel(&file.target).await?;
        Ok(client)
    }

    async fn connected(&self, file: &File) -> Client {
        let mut client = self.connect(file).await.expect("refused");
        client.echoes().await;
        client
    }

    async fn is_refused(&self, file: &File) {
        let code = self.connect(file).await.err().expect("it got in");
        assert_eq!(code, tsgu::E_PROXY_COOKIE_AUTHENTICATION_ACCESS_DENIED);
    }
}

struct Client(WebSocketStream<TcpStream>);

fn utf16(text: &str) -> Vec<u8> {
    let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut out = (bytes.len() as u16).to_le_bytes().to_vec();
    out.extend(bytes);
    out
}

impl Client {
    async fn new(addr: SocketAddr) -> Client {
        let (tcp, head) = Client::ask(addr).await;
        assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
        Client(WebSocketStream::from_raw_socket(tcp, Role::Client, None).await)
    }

    /// Asks for the upgrade: the socket, and the head of the answer.
    async fn ask(addr: SocketAddr) -> (TcpStream, String) {
        let mut tcp = TcpStream::connect(addr).await.unwrap();
        let request = "RDG_OUT_DATA /remoteDesktopGateway/ HTTP/1.1\r\nHost: hub\r\n\
            Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
            Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";
        tcp.write_all(request.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(tcp.read_u8().await.unwrap());
        }
        (tcp, String::from_utf8(head).unwrap())
    }

    async fn send(&mut self, kind: u16, body: &[u8]) {
        let packet = tsgu::encode_packet(kind, body);
        self.0.send(Message::binary(packet)).await.unwrap();
    }

    /// The body of the next packet, which has to be a `kind`.
    async fn packet(&mut self, kind: u16) -> Vec<u8> {
        let next = timeout(Duration::from_secs(5), self.0.next()).await;
        match next.expect("nothing within 5 s") {
            Some(Ok(Message::Binary(bytes))) => {
                assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), kind);
                bytes[8..].to_vec()
            }
            other => panic!("expected a packet, got {other:?}"),
        }
    }

    /// Up to the tunnel, which the token opens; else the error's code.
    async fn tunnel(&mut self, token: &str) -> Result<(), u32> {
        let paa = tsgu::HTTP_EXTENDED_AUTH_PAA.to_le_bytes();
        let hello = [&[1, 0, 0, 0][..], &paa].concat();
        self.send(tsgu::PKT_TYPE_HANDSHAKE_REQUEST, &hello).await;
        self.packet(tsgu::PKT_TYPE_HANDSHAKE_RESPONSE).await;
        // Capabilities, "there is a cookie", reserved.
        let create = [&[0x3f, 0, 0, 0, 1, 0, 0, 0][..], &utf16(token)].concat();
        self.send(tsgu::PKT_TYPE_TUNNEL_CREATE, &create).await;
        let reply = self.packet(tsgu::PKT_TYPE_TUNNEL_RESPONSE).await;
        match u32::from_le_bytes(reply[2..6].try_into().unwrap()) {
            tsgu::ERROR_SUCCESS => {}
            code => return Err(code),
        }
        self.send(tsgu::PKT_TYPE_TUNNEL_AUTH, &[0; 4]).await;
        self.packet(tsgu::PKT_TYPE_TUNNEL_AUTH_RESPONSE).await;
        Ok(())
    }

    async fn channel(&mut self, target: &str) -> Result<(), u32> {
        let create = [&[1, 0, 0x3d, 0x0d, 3, 0][..], &utf16(target)].concat();
        self.send(tsgu::PKT_TYPE_CHANNEL_CREATE, &create).await;
        let reply = self.packet(tsgu::PKT_TYPE_CHANNEL_RESPONSE).await;
        match u32::from_le_bytes(reply[..4].try_into().unwrap()) {
            tsgu::ERROR_SUCCESS => Ok(()),
            code => Err(code),
        }
    }

    async fn echoes(&mut self) {
        let data = tsgu::encode_data(b"ping");
        self.0.send(Message::binary(data)).await.unwrap();
        let reply = self.packet(tsgu::PKT_TYPE_DATA).await;
        assert_eq!(tsgu::parse_data_payload(&reply), Some(&b"ping"[..]));
    }

    /// The hub ends it, within 2 s.
    async fn ends(mut self) {
        let end = async {
            while let Some(Ok(msg)) = self.0.next().await {
                if msg.is_close() {
                    return;
                }
            }
        };
        let ended = timeout(Duration::from_secs(2), end).await;
        ended.expect("the tunnel is still open");
    }

    /// Longer than the hub needs for a few of its checks.
    async fn stays(&mut self) {
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.echoes().await;
    }
}

#[tokio::test]
async fn a_file_opens_its_instance_only() {
    let mut s = setup().await;
    let (quick, (_, saved)) = (s.quick().await, s.saved(json!({"label": "Laptop"})).await);
    for file in [&quick, &saved] {
        let mut client = s.connected(file).await;
        client.stays().await;
        let (kind, args) = s.streams.recv().await.unwrap();
        assert_eq!(kind, "tcp.forward");
        assert_eq!(args, json!({"instance": "win", "port": 3389}));
    }
    // With the target of another file, and with none that there is.
    for target in [saved.target.as_str(), "win", "127.0.0.1"] {
        let mixed = File {
            token: quick.token.clone(),
            target: target.to_owned(),
        };
        let code = s.connect(&mixed).await.err().expect("it got in");
        assert_eq!(code, tsgu::E_PROXY_RAP_ACCESSDENIED, "{target}");
    }
    assert!(s.streams.try_recv().is_err(), "the agent was asked");
}

#[tokio::test]
async fn a_wrong_token_opens_nothing_and_is_counted() {
    let mut s = setup().await;
    let good = s.quick().await;
    let bad = |token: String| File {
        token,
        target: good.target.clone(),
    };
    let changed = format!("{}x", good.token);
    s.is_refused(&bad(String::new())).await;
    s.is_refused(&bad(changed)).await;
    // A session's token isn't one of the gateway's.
    s.is_refused(&bad(s.hub.session.clone())).await;
    assert!(s.streams.try_recv().is_err(), "the agent was asked");
    s.connected(&good).await;

    for i in 3..20 {
        s.is_refused(&bad(format!("rdp_q_{i}"))).await;
    }
    // Over the limit there is no upgrade, also with a good token.
    let mut tcp = TcpStream::connect(s.addr).await.unwrap();
    let request = "RDG_OUT_DATA /remoteDesktopGateway/ HTTP/1.1\r\nHost: hub\r\n\
        Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
        Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";
    tcp.write_all(request.as_bytes()).await.unwrap();
    let mut head = [0; 13];
    tcp.read_exact(&mut head).await.unwrap();
    assert_eq!(&head, b"HTTP/1.1 429 ");
}

/// Skipping a step gets nobody past the token.
#[tokio::test]
async fn sockets_without_a_token_are_few() {
    let s = setup().await;
    let good = s.quick().await;
    // Ones that have shown a token take no place.
    let mut open = Vec::new();
    for _ in 0..10 {
        open.push(s.connected(&good).await);
    }
    let mut silent = Vec::new();
    for _ in 0..8 {
        silent.push(Client::new(s.addr).await);
    }
    let (_, head) = Client::ask(s.addr).await;
    assert!(head.starts_with("HTTP/1.1 503 "), "{head}");
    drop(silent);
    let free = async {
        while !Client::ask(s.addr).await.1.starts_with("HTTP/1.1 101 ") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(5), free).await.expect("full");
}

#[tokio::test]
async fn no_step_can_be_skipped() {
    let mut s = setup().await;
    let file = s.quick().await;
    let create = [&[1, 0, 0x3d, 0x0d, 3, 0][..], &utf16(&file.target)].concat();
    for (kind, body) in [
        (tsgu::PKT_TYPE_CHANNEL_CREATE, create.as_slice()),
        (tsgu::PKT_TYPE_TUNNEL_AUTH, &[0; 4]),
        (tsgu::PKT_TYPE_DATA, &[1, 0, 65]),
    ] {
        let mut first = Client::new(s.addr).await;
        first.send(kind, body).await;
        first.ends().await;

        let mut second = Client::new(s.addr).await;
        second
            .send(tsgu::PKT_TYPE_HANDSHAKE_REQUEST, &[1, 0, 0, 0, 2, 0])
            .await;
        second.packet(tsgu::PKT_TYPE_HANDSHAKE_RESPONSE).await;
        second.send(kind, body).await;
        second.ends().await;
    }
    assert!(s.streams.try_recv().is_err(), "the agent was asked");
}

/// A saved file outlives the session that made it, so a stolen session must
/// not be enough to make one.
#[tokio::test]
async fn saving_a_file_needs_a_fresh_code() {
    let s = setup().await;
    s.hub.clock.advance(STALE);
    for body in [
        json!({"label": "Laptop"}),
        json!({"label": "Laptop", "expires_in_days": 1}),
    ] {
        let (status, reply) = s.save(body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
        assert_eq!(reply["error"]["code"], "reauth_required", "{reply}");
    }
    assert_eq!(s.tokens().await, 0);

    // One that ends with the session doesn't, nor does revoking.
    let quick = s.quick().await;
    s.connected(&quick).await;
    session::mark_fresh(&s.hub.state.db, 1, s.hub.clock.now())
        .await
        .unwrap();
    let (id, _) = s.saved(json!({"label": "Laptop"})).await;
    s.hub.clock.advance(STALE);
    let (status, _) = s.hub.delete(&format!("{}/tokens/{id}", s.base)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn a_quick_file_ends_with_its_session() {
    let s = setup().await;
    let now = s.hub.clock.now();
    let other = session::create(&s.hub.state.db, 1, now).await.unwrap();
    let mine = s.quick().await;
    let (_, reply) = s
        .hub
        .request(
            Method::POST,
            &format!("{}/connect", s.base),
            Some(&other),
            &[],
            Some(json!({})),
        )
        .await;
    let theirs = File::of(&reply);
    let mut my_client = s.connected(&mine).await;
    let their_client = s.connected(&theirs).await;

    logout(&s.hub, &other).await;
    their_client.ends().await;
    s.is_refused(&theirs).await;
    my_client.stays().await;
    s.connected(&mine).await;
}

/// `admin sign-out-all` and `reset-login` are another process: the hub hears
/// nothing, and only the database shows it.
#[tokio::test]
async fn signing_out_everywhere_ends_every_file() {
    let s = setup().await;
    let files = [s.quick().await, s.saved(json!({"label": "a"})).await.1];
    let mut clients = Vec::new();
    for file in &files {
        clients.push(s.connected(file).await);
    }
    session::delete_all(&s.hub.state.db).await.unwrap();
    for client in clients {
        client.ends().await;
    }
    for file in &files {
        s.is_refused(file).await;
    }
}

/// Five minutes are for connecting: who is connected stays.
#[tokio::test]
async fn a_quick_file_opens_for_five_minutes() {
    let s = setup().await;
    let file = s.quick().await;
    s.hub.clock.advance(Duration::from_secs(299));
    let mut client = s.connected(&file).await;
    s.hub.clock.advance(Duration::from_secs(1));
    s.is_refused(&file).await;
    client.stays().await;
}

/// The end date of a saved file is the end of the access, also for who is
/// connected.
#[tokio::test]
async fn a_saved_file_ends_on_its_day() {
    let s = setup().await;
    let (id, short) = s.saved(json!({"label": "a", "expires_in_days": 1})).await;
    let (_, long) = s.saved(json!({"label": "b"})).await;
    let on_short = s.connected(&short).await;
    let mut on_long = s.connected(&long).await;
    // The agent's link doesn't outlive a day of the test clock, so the day is
    // brought here.
    let (_, list) = s.hub.get(&format!("{}/tokens", s.base)).await;
    let list = list.as_array().unwrap();
    let ends = list.iter().find(|token| token["id"] == id).unwrap()["expires_at"].as_i64();
    let now = session::unix(s.hub.clock.now());
    assert_eq!(ends, Some(now + DAY));
    sqlx::query("UPDATE rdp_tokens SET expires_at = ? WHERE id = ?")
        .bind(now + 5)
        .bind(id)
        .execute(&s.hub.state.db)
        .await
        .unwrap();
    s.hub.clock.advance(Duration::from_secs(5));
    on_short.ends().await;
    s.is_refused(&short).await;
    on_long.stays().await;
}

#[tokio::test]
async fn revoking_a_file_ends_it_and_no_other() {
    let s = setup().await;
    let (id, gone) = s.saved(json!({"label": "a"})).await;
    let (_, kept) = s.saved(json!({"label": "b"})).await;
    let on_gone = s.connected(&gone).await;
    let mut on_kept = s.connected(&kept).await;
    let (status, _) = s.hub.delete(&format!("{}/tokens/{id}", s.base)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    on_gone.ends().await;
    s.is_refused(&gone).await;
    on_kept.stays().await;
    assert_eq!(s.tokens().await, 1);
}

/// A rename or a move revokes what there is for the name, so none may be made
/// while it runs.
#[tokio::test]
async fn no_file_is_made_while_the_name_changes() {
    let s = setup().await;
    let state = &s.hub.state;
    let claim = state.locks.claim_rollback("id-homelab", "win").unwrap();
    for path in ["connect", "tokens"] {
        let url = format!("{}/{path}", s.base);
        let (status, reply) = s.hub.post(&url, json!({"label": "a"})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}: {reply}");
        assert_eq!(reply["error"]["code"], "conflict", "{path}: {reply}");
    }
    assert_eq!(s.tokens().await, 0);
    drop(claim);
    s.saved(json!({"label": "a"})).await;
}

/// An instance that was deleted on the host itself takes its files with it: one
/// that gets its name later isn't open to who has them.
#[tokio::test]
async fn a_file_of_an_instance_that_is_gone_ends() {
    let s = setup().await;
    let (_, file) = s.saved(json!({"label": "a"})).await;
    let open = s.connected(&file).await;
    let state = &s.hub.state;

    let there = [json!({"name": "win", "project": "default"})];
    store::revoke_gone(state, "id-homelab", &there).await;
    assert_eq!(s.tokens().await, 1);

    // In a swap its name has nobody for a moment.
    let claim = state.locks.claim_rollback("id-homelab", "win").unwrap();
    store::revoke_gone(state, "id-homelab", &[]).await;
    assert_eq!(s.tokens().await, 1);
    drop(claim);

    store::revoke_gone(state, "id-homelab", &[]).await;
    assert_eq!(s.tokens().await, 0);
    open.ends().await;
    s.is_refused(&file).await;
}
