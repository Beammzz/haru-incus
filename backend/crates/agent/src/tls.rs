//! TLS to the hub: TLS 1.3 with the aws-lc-rs provider, the agent's own
//! certificate as client certificate, and a server verifier that accepts
//! only the pinned hub certificate (by SHA-256 fingerprint) but still checks
//! the handshake signature, so the peer must hold the hub's key.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use url::{Host, Url};

/// TCP connect plus TLS handshake must finish within this, per hub URL.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Client config: TLS 1.3 only, client certificate `cert_der`/`key_der`
/// (PKCS#8), hub certificate pinned to `hub_fingerprint`.
pub fn client_config(
    cert_der: &[u8],
    key_der: &[u8],
    hub_fingerprint: &str,
) -> anyhow::Result<ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = PinnedHub {
        fingerprint: hub_fingerprint.to_owned(),
        algs: provider.signature_verification_algorithms,
    };
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_client_auth_cert(
            vec![CertificateDer::from(cert_der.to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der.to_vec())),
        )
        .context("loading the agent certificate")?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// Connect to the hub at base URL `url` (`https://host:port/`) and finish the
/// TLS handshake, within `CONNECT_TIMEOUT`.
pub async fn connect(url: &Url, config: Arc<ClientConfig>) -> anyhow::Result<TlsStream<TcpStream>> {
    anyhow::ensure!(url.scheme() == "https", "hub URL {url} is not https");
    let host = url
        .host()
        .with_context(|| format!("hub URL {url} has no host"))?;
    let port = url
        .port_or_known_default()
        .with_context(|| format!("hub URL {url} has no port"))?;
    // The name is only used for SNI: the verifier ignores it.
    let (addr, name) = match host {
        Host::Domain(d) => (d.to_owned(), ServerName::try_from(d.to_owned())?),
        Host::Ipv4(ip) => (ip.to_string(), ServerName::IpAddress(IpAddr::V4(ip).into())),
        Host::Ipv6(ip) => (ip.to_string(), ServerName::IpAddress(IpAddr::V6(ip).into())),
    };
    let attempt = async {
        let tcp = TcpStream::connect((addr.as_str(), port))
            .await
            .context("connecting")?;
        // Shells: the echo of a key shouldn't wait for more.
        let _ = tcp.set_nodelay(true);
        TlsConnector::from(config)
            .connect(name, tcp)
            .await
            .context("TLS handshake")
    };
    tokio::time::timeout(CONNECT_TIMEOUT, attempt)
        .await
        .context("timed out")?
}

/// Accepts exactly the hub certificate whose fingerprint is pinned. No web
/// PKI: names, chains and validity dates are not checked.
#[derive(Debug)]
struct PinnedHub {
    fingerprint: String,
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedHub {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let got = protocol::fingerprint(end_entity);
        if got == self.fingerprint {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(format!(
                "hub certificate fingerprint {got} does not match the pinned {}",
                self.fingerprint
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        // Only TLS 1.3 is offered.
        Err(rustls::Error::General("TLS 1.2 is not allowed".into()))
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
