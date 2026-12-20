//! Hub identity, host creation and enrollment over the real mTLS agent listener.

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use protocol::EnrollToken;
use rustls::client::ResolvesClientCert;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::sign::CertifiedKey;
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use serde_json::{Value, json};
use server::agents::enroll::{self, FAIL_LIMIT, FAIL_WINDOW};
use server::agents::identity::{self, Identity};
use server::agents::listener;
use server::app::{AppState, router};
use server::auth::{create_user, session};
use server::clock::{Clock, TestClock};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::tungstenite;
use tower::ServiceExt;

mod common;

const T: u64 = 1_800_000_000;

/// An agent's self-signed client certificate and key.
struct AgentCert {
    cert: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
}

impl AgentCert {
    fn new() -> AgentCert {
        let c = rcgen::generate_simple_self_signed(vec!["agent".into()]).unwrap();
        AgentCert {
            cert: c.cert.der().clone(),
            key: PrivatePkcs8KeyDer::from(c.signing_key.serialize_der()),
        }
    }

    fn fingerprint(&self) -> String {
        protocol::fingerprint(&self.cert)
    }
}

/// What the client presents.
enum ClientAuth<'a> {
    None,
    Cert(&'a AgentCert),
    /// `cert`'s certificate, but the handshake signed with `key_of`'s key.
    WrongKey {
        cert: &'a AgentCert,
        key_of: &'a AgentCert,
    },
}

struct Hub {
    state: AppState,
    clock: TestClock,
    addr: SocketAddr,
    session: String,
}

impl Hub {
    async fn new() -> Hub {
        let clock = TestClock::new(SystemTime::UNIX_EPOCH + Duration::from_secs(T));
        let mut config = common::test_config();
        config.agent_urls = vec![
            "https://192.0.2.10:8485".parse().unwrap(),
            "https://hub.example.com:8485".parse().unwrap(),
        ];
        let state = common::state_with(config, Arc::new(clock.clone())).await;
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
        tokio::spawn(listener::serve(tcp, state.clone()));
        Hub {
            state,
            clock,
            addr,
            session,
        }
    }

    /// `POST /api/v1/hosts` as the signed-in user.
    async fn add_host_raw(&self, body: Value) -> (StatusCode, Value) {
        let req = Request::post("/api/v1/hosts")
            .header(header::AUTHORIZATION, format!("Bearer {}", self.session))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = router(self.state.clone()).oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    /// Add a host and return its decoded token.
    async fn add_host(&self, name: &str) -> EnrollToken {
        let (status, body) = self.add_host_raw(json!({ "name": name })).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        EnrollToken::decode(body["token"].as_str().unwrap()).unwrap()
    }

    async fn tls(&self, auth: ClientAuth<'_>) -> std::io::Result<TlsStream<TcpStream>> {
        let provider = listener::provider();
        let builder = ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinnedHub {
                fingerprint: self.state.identity.fingerprint.clone(),
                provider: provider.clone(),
            }));
        let config = match auth {
            ClientAuth::None => builder.with_no_client_auth(),
            ClientAuth::Cert(c) => builder
                .with_client_auth_cert(
                    vec![c.cert.clone()],
                    PrivateKeyDer::Pkcs8(c.key.clone_key()),
                )
                .unwrap(),
            ClientAuth::WrongKey { cert, key_of } => {
                let key = provider
                    .key_provider
                    .load_private_key(PrivateKeyDer::Pkcs8(key_of.key.clone_key()))
                    .unwrap();
                builder.with_client_cert_resolver(Arc::new(Fixed(Arc::new(CertifiedKey::new(
                    vec![cert.cert.clone()],
                    key,
                )))))
            }
        };
        let tcp = TcpStream::connect(self.addr).await?;
        TlsConnector::from(Arc::new(config))
            .connect(ServerName::try_from("localhost").unwrap(), tcp)
            .await
    }

    /// `POST /enroll` over a new connection presenting `cert`.
    async fn enroll_raw(&self, cert: &AgentCert, body: String) -> (StatusCode, Value) {
        let stream = self.tls(ClientAuth::Cert(cert)).await.unwrap();
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .unwrap();
        tokio::spawn(conn);
        let req = Request::post("/enroll")
            .header(header::HOST, "localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(body)))
            .unwrap();
        let res = sender.send_request(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn enroll(&self, cert: &AgentCert, token: &EnrollToken) -> (StatusCode, Value) {
        let body = json!({ "host_id": token.host_id, "secret": token.secret });
        self.enroll_raw(cert, body.to_string()).await
    }

    async fn pinned(&self, host_id: &str) -> Option<String> {
        sqlx::query_scalar("SELECT agent_fingerprint FROM hosts WHERE id = ?")
            .bind(host_id)
            .fetch_one(&self.state.db)
            .await
            .unwrap()
    }

    /// Open `GET /agent` as a WebSocket presenting `cert`.
    async fn agent_ws(
        &self,
        auth: ClientAuth<'_>,
    ) -> Result<tokio_tungstenite::WebSocketStream<TlsStream<TcpStream>>, tungstenite::Error> {
        let stream = self.tls(auth).await.map_err(tungstenite::Error::Io)?;
        tokio_tungstenite::client_async("ws://localhost/agent", stream)
            .await
            .map(|(ws, _)| ws)
    }
}

/// Accepts exactly the hub certificate with this fingerprint, as an agent will.
#[derive(Debug)]
struct PinnedHub {
    fingerprint: String,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedHub {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if protocol::fingerprint(end_entity) == self.fingerprint {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("hub fingerprint mismatch".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algs = &self.provider.signature_verification_algorithms;
        rustls::crypto::verify_tls12_signature(message, cert, dss, algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algs = &self.provider.signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, cert, dss, algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
struct Fixed(Arc<CertifiedKey>);

impl ResolvesClientCert for Fixed {
    fn resolve(&self, _: &[&[u8]], _: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        Some(self.0.clone())
    }

    fn has_certs(&self) -> bool {
        true
    }
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("incus-ui-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn identity_persists_across_loads() {
    let dir = temp_dir("identity");
    let urls = [
        "https://192.0.2.10:8485".parse().unwrap(),
        "https://hub.example.com:8485".parse().unwrap(),
    ];
    let first = identity::load_or_create(&dir, &urls).unwrap();
    assert_eq!(first.fingerprint, protocol::fingerprint(&first.cert_der));
    let key_mode = std::fs::metadata(dir.join(identity::KEY_FILE))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(key_mode & 0o777, 0o600);

    let again = identity::load_or_create(&dir, &[]).unwrap();
    assert_eq!(again.fingerprint, first.fingerprint);
    assert_eq!(again.key_der, first.key_der);

    // Valid for the agent URLs' hosts and localhost.
    let cert = CertificateDer::from(first.cert_der.clone());
    let ee = webpki::EndEntityCert::try_from(&cert).unwrap();
    for name in ["192.0.2.10", "hub.example.com", "localhost"] {
        let name = ServerName::try_from(name).unwrap();
        ee.verify_is_valid_for_subject_name(&name).unwrap();
    }

    // Only one of the two files: refuse rather than replace the identity.
    std::fs::remove_file(dir.join(identity::CERT_FILE)).unwrap();
    assert!(identity::load_or_create(&dir, &[]).is_err());
    assert!(dir.join(identity::KEY_FILE).exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn identity_key_is_p384() {
    let id = Identity::generate(&[]).unwrap();
    let key = rcgen::KeyPair::try_from(id.key_der.as_slice()).unwrap();
    assert!(key.is_compatible(&rcgen::PKCS_ECDSA_P384_SHA384));
}

#[tokio::test]
async fn create_host_returns_decodable_token() {
    let hub = Hub::new().await;
    let (status, body) = hub.add_host_raw(json!({ "name": "web-1.home" })).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let raw = body["token"].as_str().unwrap();
    assert_eq!(
        body["install_command"],
        format!("incus-ui-agent enroll {raw}")
    );
    let token = EnrollToken::decode(raw).unwrap();
    assert_eq!(token.hub_fingerprint, hub.state.identity.fingerprint);
    assert_eq!(token.host_id, body["host_id"].as_str().unwrap());
    assert_eq!(
        token.hub_urls,
        ["https://192.0.2.10:8485/", "https://hub.example.com:8485/"]
    );
    // 16 and 32 random bytes, base64url without padding.
    assert_eq!(token.host_id.len(), 22);
    assert_eq!(token.secret.len(), 43);

    // Only the secret's hash is stored; the host is pending (no agent pinned).
    let stored: String =
        sqlx::query_scalar("SELECT secret_hash FROM enroll_tokens WHERE host_id = ?")
            .bind(&token.host_id)
            .fetch_one(&hub.state.db)
            .await
            .unwrap();
    assert_eq!(stored, enroll::secret_hash(&token.secret));
    assert_ne!(stored, token.secret);
    assert_eq!(hub.pinned(&token.host_id).await, None);
}

#[tokio::test]
async fn create_host_validates_name_and_auth() {
    let hub = Hub::new().await;
    hub.add_host("web-1").await;
    let (status, body) = hub.add_host_raw(json!({ "name": "web-1" })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "conflict");
    for bad in [
        json!({ "name": "" }),
        json!({ "name": "a b" }),
        json!({ "name": "x".repeat(65) }),
        json!({}),
    ] {
        let (status, body) = hub.add_host_raw(bad.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(body["error"]["code"], "bad_request");
    }
    let res = router(hub.state.clone())
        .oneshot(
            Request::post("/api/v1/hosts")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"name":"web-2"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn enroll_pins_fingerprint() {
    let hub = Hub::new().await;
    let token = hub.add_host("web-1").await;
    let agent = AgentCert::new();
    let (status, body) = hub.enroll(&agent, &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["host_id"], token.host_id);
    assert_eq!(hub.pinned(&token.host_id).await, Some(agent.fingerprint()));
}

#[tokio::test]
async fn enroll_token_single_use() {
    let hub = Hub::new().await;
    let token = hub.add_host("web-1").await;
    let agent = AgentCert::new();
    assert_eq!(hub.enroll(&agent, &token).await.0, StatusCode::OK);
    let (status, refused) = hub.enroll(&agent, &token).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(refused["error"]["code"], "enroll_refused");
    let other = AgentCert::new();
    assert_eq!(hub.enroll(&other, &token).await.0, StatusCode::FORBIDDEN);
    assert_eq!(hub.pinned(&token.host_id).await, Some(agent.fingerprint()));
    // Even with the pin gone, the used token stays used.
    sqlx::query("UPDATE hosts SET agent_fingerprint = NULL")
        .execute(&hub.state.db)
        .await
        .unwrap();
    assert_eq!(hub.enroll(&other, &token).await.0, StatusCode::FORBIDDEN);
    assert_eq!(hub.pinned(&token.host_id).await, None);
}

#[tokio::test]
async fn enroll_token_expires_after_1h() {
    let hub = Hub::new().await;
    let token = hub.add_host("web-1").await;
    hub.clock.advance(Duration::from_secs(3599));
    let late = hub.add_host("web-2").await;
    hub.clock.advance(Duration::from_secs(1));
    let agent = AgentCert::new();
    assert_eq!(hub.enroll(&agent, &token).await.0, StatusCode::FORBIDDEN);
    assert_eq!(hub.pinned(&token.host_id).await, None);
    // A token made later is still good.
    assert_eq!(hub.enroll(&agent, &late).await.0, StatusCode::OK);
}

#[tokio::test]
async fn enroll_cannot_repin_a_pinned_host() {
    let hub = Hub::new().await;
    let token = hub.add_host("web-1").await;
    let agent = AgentCert::new();
    assert_eq!(hub.enroll(&agent, &token).await.0, StatusCode::OK);
    // A second unused token for the same host still cannot replace the pin.
    let mut conn = hub.state.db.acquire().await.unwrap();
    let secret = enroll::issue_token(&mut conn, &token.host_id, hub.clock.now())
        .await
        .unwrap();
    drop(conn);
    let second = EnrollToken {
        secret,
        ..token.clone()
    };
    let intruder = AgentCert::new();
    assert_eq!(
        hub.enroll(&intruder, &second).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(hub.pinned(&token.host_id).await, Some(agent.fingerprint()));
}

#[tokio::test]
async fn enroll_one_cert_cannot_pin_two_hosts() {
    let hub = Hub::new().await;
    let a = hub.add_host("web-1").await;
    let b = hub.add_host("web-2").await;
    let agent = AgentCert::new();
    assert_eq!(hub.enroll(&agent, &a).await.0, StatusCode::OK);
    assert_eq!(hub.enroll(&agent, &b).await.0, StatusCode::FORBIDDEN);
    assert_eq!(hub.pinned(&b.host_id).await, None);
}

#[tokio::test]
async fn enroll_failures_look_the_same() {
    let hub = Hub::new().await;
    let token = hub.add_host("web-1").await;
    let agent = AgentCert::new();
    let wrong_secret = json!({ "host_id": token.host_id, "secret": "x".repeat(43) });
    let unknown_host = json!({ "host_id": "nope", "secret": token.secret });
    let extra_field = json!({ "host_id": token.host_id, "secret": token.secret, "x": 1 });
    let mut bodies = Vec::new();
    for body in [
        wrong_secret.to_string(),
        unknown_host.to_string(),
        extra_field.to_string(),
        "not json".to_owned(),
    ] {
        let (status, json) = hub.enroll_raw(&agent, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        bodies.push(json);
    }
    assert!(bodies.iter().all(|b| *b == bodies[0]), "{bodies:?}");
    assert_eq!(hub.pinned(&token.host_id).await, None);
    // None of that used up the token.
    assert_eq!(hub.enroll(&agent, &token).await.0, StatusCode::OK);
}

#[tokio::test]
async fn enroll_rate_limited_after_10_failures() {
    let hub = Hub::new().await;
    let token = hub.add_host("web-1").await;
    let agent = AgentCert::new();
    let wrong = json!({ "host_id": token.host_id, "secret": "wrong" }).to_string();
    for _ in 0..FAIL_LIMIT {
        assert_eq!(
            hub.enroll_raw(&agent, wrong.clone()).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let (status, body) = hub.enroll(&agent, &token).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["error"]["code"], "rate_limited");
    assert_eq!(hub.pinned(&token.host_id).await, None);
    hub.clock.advance(FAIL_WINDOW);
    assert_eq!(hub.enroll(&agent, &token).await.0, StatusCode::OK);
}

#[tokio::test]
async fn agent_listener_requires_client_cert() {
    let hub = Hub::new().await;
    // With TLS 1.3 the server's refusal arrives after the client's handshake.
    let result = match hub.tls(ClientAuth::None).await {
        Err(e) => Err(e),
        Ok(stream) => {
            let (mut sender, conn) =
                hyper::client::conn::http1::handshake::<_, Full<Bytes>>(TokioIo::new(stream))
                    .await
                    .unwrap();
            tokio::spawn(conn);
            let req = Request::get("/agent")
                .header(header::HOST, "localhost")
                .body(Full::default())
                .unwrap();
            sender
                .send_request(req)
                .await
                .map(|_| ())
                .map_err(std::io::Error::other)
        }
    };
    assert!(result.is_err());
}

#[tokio::test]
async fn agent_ws_rejects_unknown_cert() {
    let hub = Hub::new().await;
    let token = hub.add_host("web-1").await;
    hub.enroll(&AgentCert::new(), &token).await;
    match hub.agent_ws(ClientAuth::Cert(&AgentCert::new())).await {
        Err(tungstenite::Error::Http(res)) => assert_eq!(res.status(), StatusCode::FORBIDDEN),
        other => panic!("expected 403, got {:?}", other.map(|_| ())),
    }
}

#[tokio::test]
async fn agent_ws_accepts_pinned_cert() {
    use futures_util::{SinkExt, StreamExt};
    let hub = Hub::new().await;
    let token = hub.add_host("web-1").await;
    let agent = AgentCert::new();
    assert_eq!(hub.enroll(&agent, &token).await.0, StatusCode::OK);
    let mut ws = hub.agent_ws(ClientAuth::Cert(&agent)).await.unwrap();
    ws.send(tungstenite::Message::Close(None)).await.unwrap();
    // The hub answers the close, then drops the connection. It cannot send a
    // TLS close_notify (axum gives no access to the upgraded stream), so the
    // end after the Close frame may show as an unexpected EOF.
    let reply = ws.next().await.unwrap().unwrap();
    assert!(matches!(reply, tungstenite::Message::Close(_)), "{reply:?}");
    match ws.next().await {
        None => {}
        Some(Err(tungstenite::Error::Io(e))) => {
            assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof)
        }
        Some(other) => panic!("expected the end, got {other:?}"),
    }
}

#[tokio::test]
async fn pinned_cert_without_its_key_is_refused() {
    let hub = Hub::new().await;
    let token = hub.add_host("web-1").await;
    let agent = AgentCert::new();
    assert_eq!(hub.enroll(&agent, &token).await.0, StatusCode::OK);
    let thief = AgentCert::new();
    let result = hub
        .agent_ws(ClientAuth::WrongKey {
            cert: &agent,
            key_of: &thief,
        })
        .await;
    assert!(
        result.is_err(),
        "a copied certificate without its key got in"
    );
}
