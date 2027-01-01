//! The agent listener on `agent_bind`: TLS 1.3 that requires a client
//! certificate but accepts any at the TLS layer (the handshake still proves the
//! peer holds its key). The routes then decide by the certificate's
//! fingerprint, which each request carries as a `PeerCert` extension.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::Extension;
use axum::Router;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::{ConnectInfo, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use hyper::body::Incoming;
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls::client::danger::HandshakeSignatureValid;
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, ServerConfig, SignatureScheme};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio_rustls::TlsAcceptor;
use tower::ServiceExt;

use crate::agents::identity::Identity;
use crate::agents::{enroll, rpc};
use crate::app::AppState;
use crate::error::ApiError;
use crate::waiting::Waiting;

/// A TLS handshake must finish within this.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Lowercase hex SHA-256 of the peer's TLS client certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerCert(pub String);

/// Whether `s` is a fingerprint as stored and compared: 64 lowercase hex chars.
pub fn is_fingerprint(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The crypto provider for the agent link (aws-lc-rs, which also offers post-quantum key exchange).
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// TLS 1.3 server config with the hub identity, requiring a client certificate.
pub fn tls_config(identity: &Identity) -> anyhow::Result<ServerConfig> {
    let provider = provider();
    let verifier = AnyClientCert {
        algs: provider.signature_verification_algorithms,
    };
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(verifier))
        .with_single_cert(
            vec![CertificateDer::from(identity.cert_der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key_der.clone())),
        )
        .context("loading the hub certificate")?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// Limits of the agent listener. Any client certificate gets as far as a
/// request, so they are for what comes before an agent is known: its link, which
/// needs a pinned certificate, takes no slot, and nobody can keep it out.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Connections served at once that aren't an agent's link yet; more wait in
    /// the kernel's accept queue.
    pub max_connections: usize,
    /// How many of those may come from one address; more are closed.
    pub max_per_address: usize,
    /// A connection has to end or become a link within this.
    pub connection_timeout: Duration,
    /// A `POST /enroll` body must arrive within this.
    pub enroll_body_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_connections: 128,
            max_per_address: 16,
            connection_timeout: Duration::from_secs(30),
            enroll_body_timeout: Duration::from_secs(10),
        }
    }
}

/// How often hosts are checked for silent agents, so a host goes offline
/// between `OFFLINE_AFTER` and `OFFLINE_AFTER + SWEEP_EVERY` after its last message.
const SWEEP_EVERY: Duration = Duration::from_secs(1);

/// Routes of the agent listener.
pub fn router(state: AppState) -> Router {
    router_with(state, Limits::default())
}

pub fn router_with(state: AppState, limits: Limits) -> Router {
    Router::new()
        .route("/enroll", post(enroll::handler))
        .route("/agent", get(agent_ws))
        .layer(Extension(limits))
        .with_state(state)
}

/// Accept agent connections on `listener` until it fails, with default limits.
pub async fn serve(listener: TcpListener, state: AppState) -> anyhow::Result<()> {
    serve_with(listener, state, Limits::default()).await
}

/// Accept agent connections on `listener`, and mark silent hosts offline.
pub async fn serve_with(
    listener: TcpListener,
    state: AppState,
    limits: Limits,
) -> anyhow::Result<()> {
    let acceptor = TlsAcceptor::from(Arc::new(tls_config(&state.identity)?));
    let registry = state.registry.clone();
    // Stops with this function (also when its future is dropped).
    let _sweeper = AbortOnDrop(tokio::spawn(async move {
        let mut tick = tokio::time::interval(SWEEP_EVERY);
        loop {
            tick.tick().await;
            registry.sweep();
        }
    }));
    let app = router_with(state, limits);
    let slots = Arc::new(Semaphore::new(limits.max_connections));
    let waiting = Waiting::new(limits.max_connections, limits.max_per_address);
    loop {
        let slot = slots.clone().acquire_owned().await?;
        let (tcp, peer) = match listener.accept().await {
            Ok(conn) => conn,
            Err(e) => {
                // For example out of file descriptors: wait, don't spin.
                tracing::warn!("agent listener: accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Some(place) = waiting.enter(peer.ip()) else {
            tracing::warn!("agent listener: too many connections from {}", peer.ip());
            continue;
        };
        // Shells: a key pressed shouldn't wait for more.
        let _ = tcp.set_nodelay(true);
        let acceptor = acceptor.clone();
        let app = app.clone();
        tokio::spawn(async move {
            let _held = (slot, place);
            let served = connection(acceptor, app, tcp, peer);
            let result = tokio::time::timeout(limits.connection_timeout, served)
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("it took too long")));
            if let Err(e) = result {
                tracing::warn!("agent connection from {peer}: {e:#}");
            }
        });
    }
}

/// Serve one request. Returns once it is answered, also when that made it a
/// link, which then goes on by itself.
async fn connection(
    acceptor: TlsAcceptor,
    app: Router,
    tcp: tokio::net::TcpStream,
    peer: SocketAddr,
) -> anyhow::Result<()> {
    let tls = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp))
        .await
        .context("TLS handshake timed out")?
        .context("TLS handshake")?;
    let cert = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .context("no client certificate")?;
    let fingerprint = PeerCert(protocol::fingerprint(cert));
    let service = hyper::service::service_fn(move |mut req: hyper::Request<Incoming>| {
        req.extensions_mut().insert(fingerprint.clone());
        req.extensions_mut().insert(ConnectInfo(peer));
        app.clone().oneshot(req)
    });
    hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HANDSHAKE_TIMEOUT)
        // An agent sends one request for each connection.
        .keep_alive(false)
        .serve_connection(TokioIo::new(tls), service)
        .with_upgrades()
        .await
        .context("serving")
}

/// `GET /agent` (WebSocket): only for a certificate pinned on some host;
/// anything else is `403 forbidden` before the upgrade. The link is then
/// served by `rpc::run_link`.
async fn agent_ws(
    State(state): State<AppState>,
    Extension(PeerCert(fingerprint)): Extension<PeerCert>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let host: Option<String> =
        sqlx::query_scalar("SELECT id FROM hosts WHERE agent_fingerprint = ?")
            .bind(&fingerprint)
            .fetch_optional(&state.db)
            .await?;
    let Some(host_id) = host else {
        return Err(ApiError::AGENT_REFUSED);
    };
    let Ok(ws) = ws else {
        return Err(ApiError::NOT_WEBSOCKET);
    };
    Ok(ws
        .max_message_size(rpc::MAX_MESSAGE)
        .max_frame_size(rpc::MAX_MESSAGE)
        .on_upgrade(move |socket| rpc::run_link(state, host_id, fingerprint, socket))
        .into_response())
}

/// Aborts the task when dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Requires a client certificate and checks that the peer signed the
/// handshake with its key, but trusts no chain: the hub pins fingerprints.
#[derive(Debug)]
struct AnyClientCert {
    algs: WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for AnyClientCert {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}
