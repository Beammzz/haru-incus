//! An in-process hub with the real mTLS agent listener and a hand-rolled
//! WebSocket agent, shared by the registry and instance tests.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use protocol::{AgentMsg, Hello, HubMsg, PROTOCOL_VERSION};
use serde_json::Value;
use server::agents::listener::{self, Limits};
use server::agents::registry::{HubEvent, Registry};
use server::agents::rpc::LinkTiming;
use server::app::{AppState, router};
use server::auth::{create_user, session};
use server::clock::{Clock, TestClock};
use server::hosts::status::HostStatus;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tower::ServiceExt;

use super::tls::{self, AgentCert};

pub const T: u64 = 1_800_000_000;

pub fn at(secs: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
}

pub struct Hub {
    pub state: AppState,
    pub clock: TestClock,
    pub addr: SocketAddr,
    /// A fresh session (TOTP given just now).
    pub session: String,
    /// The `listener::serve_with` task.
    pub server: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl Hub {
    pub async fn new() -> Hub {
        Hub::with(LinkTiming::default(), Limits::default()).await
    }

    pub async fn with(timing: LinkTiming, limits: Limits) -> Hub {
        let clock = TestClock::new(at(T));
        let mut state = super::state_with(super::test_config(), Arc::new(clock.clone())).await;
        state.registry = Arc::new(Registry::new(Arc::new(clock.clone()), timing));
        state.updates = Arc::new(server::updates::Updates::new(
            state.db.clone(),
            state.registry.clone(),
            state.jobs.clone(),
            state.clock.clone(),
            state.changes.clone(),
        ));
        create_user(
            &state.db,
            "alice",
            "correct horse battery",
            "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
        )
        .await
        .unwrap();
        let session = session::create(&state.db, 1, clock.now()).await.unwrap();
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp.local_addr().unwrap();
        let server = tokio::spawn(listener::serve_with(tcp, state.clone(), limits));
        Hub {
            state,
            clock,
            addr,
            session,
            server,
        }
    }

    /// A host row, with `cert` pinned if given (as after enrollment).
    pub async fn host(&self, name: &str, cert: Option<&AgentCert>) -> String {
        let id = format!("id-{name}");
        sqlx::query(
            "INSERT INTO hosts (id, name, agent_fingerprint, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(name)
        .bind(cert.map(AgentCert::fingerprint))
        .bind(T as i64)
        .execute(&self.state.db)
        .await
        .unwrap();
        id
    }

    pub async fn tls(&self, cert: &AgentCert) -> std::io::Result<TlsStream<TcpStream>> {
        tls::connect(self.addr, &self.state.identity.fingerprint, cert).await
    }

    /// Open `GET /agent` as `cert` without saying hello.
    pub async fn raw_agent(&self, cert: &AgentCert) -> TestAgent {
        let stream = self.tls(cert).await.unwrap();
        let (ws, _) = tokio_tungstenite::client_async("ws://localhost/agent", stream)
            .await
            .unwrap();
        TestAgent { ws }
    }

    /// Connect as `cert`, say hello with `version`.
    pub async fn agent_v(&self, cert: &AgentCert, version: u32) -> TestAgent {
        let mut agent = self.raw_agent(cert).await;
        agent.send(&AgentMsg::Hello(hello(version))).await;
        agent
    }

    /// Connect as `cert` and wait until the hub has the host online.
    pub async fn agent(&self, host_id: &str, cert: &AgentCert) -> TestAgent {
        let agent = self.agent_v(cert, PROTOCOL_VERSION).await;
        self.wait_status(host_id, HostStatus::Online).await;
        agent
    }

    pub fn status(&self, host_id: &str) -> Option<HostStatus> {
        self.state.registry.host(host_id).map(|h| h.status)
    }

    pub async fn wait_status(&self, host_id: &str, want: HostStatus) {
        wait_until(|| self.status(host_id).as_ref() == Some(&want)).await;
    }

    pub async fn api(
        &self,
        method: Method,
        path: &str,
        session: Option<&str>,
    ) -> (StatusCode, Value) {
        self.request(method, path, session, &[], None).await
    }

    /// A request through the router: a bearer `session`, extra headers and a JSON body.
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        session: Option<&str>,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path);
        if let Some(s) = session {
            req = req.header(header::AUTHORIZATION, format!("Bearer {s}"));
        }
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let body = match body {
            Some(v) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let res = router(self.state.clone())
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, body)
    }

    pub async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.request(Method::POST, path, Some(&self.session), &[], Some(body))
            .await
    }

    pub async fn patch(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.request(Method::PATCH, path, Some(&self.session), &[], Some(body))
            .await
    }

    pub async fn delete(&self, path: &str) -> (StatusCode, Value) {
        self.api(Method::DELETE, path, Some(&self.session)).await
    }

    pub async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.api(Method::GET, path, Some(&self.session)).await
    }
}

pub fn hello(version: u32) -> Hello {
    Hello {
        agent_version: "0.1.0".into(),
        protocol_version: version,
        hostname: "host-a".into(),
        arch: "aarch64".into(),
        os: "NixOS 26.05".into(),
        kernel: "7.3.8".into(),
        incus_version: "7.0".into(),
        system: Some("/nix/store/abc-system".into()),
        booted_kernel: None,
        current_kernel: None,
        update_enabled: false,
        allow_reboot: false,
        reboot_note: None,
        is_hub_host: false,
        projects: true,
    }
}

/// Poll `f` until it holds, for up to 5 s.
pub async fn wait_until(f: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !f() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("condition not reached within 5 s");
}

pub struct TestAgent {
    pub ws: WebSocketStream<TlsStream<TcpStream>>,
}

impl TestAgent {
    pub async fn send(&mut self, msg: &AgentMsg) {
        let text = serde_json::to_string(msg).unwrap();
        self.ws.send(Message::text(text)).await.unwrap();
    }

    /// The next frame that is not a ping or pong, within 5 s (`None`: the link ended).
    pub async fn next(&mut self) -> Option<Message> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match self.ws.next().await {
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(m)) => return Some(m),
                    _ => return None,
                }
            }
        })
        .await
        .expect("nothing from the hub within 5 s")
    }

    /// The next request from the hub.
    pub async fn req(&mut self) -> (u64, String, Value) {
        match self.next().await {
            Some(Message::Text(t)) => match serde_json::from_str::<HubMsg>(&t).unwrap() {
                HubMsg::Req { id, op, args } => (id, op, args),
                other => panic!("expected a req, got {other:?}"),
            },
            other => panic!("expected a req, got {other:?}"),
        }
    }

    /// The next message from the hub.
    pub async fn msg(&mut self) -> HubMsg {
        match self.next().await {
            Some(Message::Text(t)) => serde_json::from_str(&t).unwrap(),
            other => panic!("expected a message, got {other:?}"),
        }
    }

    /// Output of a stream.
    pub async fn binary(&mut self, stream_id: u32, bytes: &[u8]) {
        let frame = protocol::frame::encode(stream_id, bytes);
        self.ws.send(Message::binary(frame)).await.unwrap();
    }

    /// The next frame, which must be input for a stream.
    pub async fn next_binary(&mut self) -> (u32, Vec<u8>) {
        match self.next().await {
            Some(Message::Binary(b)) => {
                let (id, bytes) = protocol::frame::decode(&b).unwrap();
                (id, bytes.to_vec())
            }
            other => panic!("expected input, got {other:?}"),
        }
    }

    /// The hub closes the link: a Close frame or the end, within 5 s.
    pub async fn expect_closed(&mut self) -> Option<String> {
        match self.next().await {
            Some(Message::Close(frame)) => frame.map(|f| f.reason.to_string()),
            None => None,
            Some(other) => panic!("expected the link to close, got {other:?}"),
        }
    }
}

pub fn res_ok(id: u64, data: Value) -> AgentMsg {
    AgentMsg::Res {
        id,
        ok: true,
        data: Some(data),
        error: None,
    }
}

/// Collect events until `f` matches one, within 5 s.
pub async fn next_event(rx: &mut broadcast::Receiver<HubEvent>, f: impl Fn(&HubEvent) -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let e = rx.recv().await.unwrap();
            if f(&e) {
                return;
            }
        }
    })
    .await
    .expect("event not seen within 5 s")
}

/// An app's socket.
pub type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// How the app proves who it is.
pub enum Auth<'a> {
    None,
    Bearer(&'a str),
    /// A cookie and, optionally, an `Origin`.
    Cookie(&'a str, Option<&'a str>),
}

/// Serve the hub's web router on a real socket.
pub async fn serve(hub: &Hub) -> SocketAddr {
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = tcp.local_addr().unwrap();
    let app = router(hub.state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(tcp, app).await });
    addr
}

pub async fn try_connect_to(
    addr: SocketAddr,
    path: &str,
    auth: Auth<'_>,
) -> Result<Ws, tungstenite::Error> {
    let mut req = format!("ws://{addr}{path}").into_client_request().unwrap();
    let headers = req.headers_mut();
    match auth {
        Auth::None => {}
        Auth::Bearer(token) => {
            headers.insert(
                header::AUTHORIZATION,
                format!("Bearer {token}").parse().unwrap(),
            );
        }
        Auth::Cookie(token, origin) => {
            headers.insert(
                header::COOKIE,
                format!("__Host-session={token}").parse().unwrap(),
            );
            if let Some(origin) = origin {
                headers.insert(header::ORIGIN, origin.parse().unwrap());
            }
        }
    }
    tokio_tungstenite::connect_async(req)
        .await
        .map(|(ws, _)| ws)
}

/// The hub sends Close `1008` `session ended` within 1 s.
pub async fn expect_session_ended(ws: &mut Ws) {
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(Some(frame)))) => {
                    assert_eq!(u16::from(frame.code), 1008);
                    assert_eq!(frame.reason.as_str(), "session ended");
                    return;
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Text(_) | Message::Binary(_))) => {}
                other => panic!("expected Close 1008, got {other:?}"),
            }
        }
    })
    .await
    .expect("no Close within 1 s");
}

pub async fn logout(hub: &Hub, token: &str) {
    let (status, _) = hub
        .api(Method::POST, "/api/v1/auth/logout", Some(token))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

/// The status and error body of a refused handshake.
pub fn refusal(result: Result<Ws, tungstenite::Error>) -> (StatusCode, Value) {
    match result {
        Err(tungstenite::Error::Http(res)) => {
            let status = res.status();
            let body = res.into_body().unwrap_or_default();
            let text = String::from_utf8_lossy(&body);
            let json = serde_json::from_str(&text)
                .unwrap_or_else(|_| panic!("not a JSON error body: {status} {text:?}"));
            (status, json)
        }
        Err(other) => panic!("expected an HTTP refusal, got {other:?}"),
        Ok(_) => panic!("the handshake was accepted"),
    }
}
