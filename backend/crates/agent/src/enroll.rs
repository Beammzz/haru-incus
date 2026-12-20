//! `incus-ui-agent enroll <token>`: make the agent's key and certificate,
//! redeem the token with the hub over mTLS, and only then save the state.

use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, StatusCode, header};
use hyper_util::rt::TokioIo;
use protocol::EnrollToken;
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ECDSA_P384_SHA384};
use serde_json::json;
use url::Url;

use crate::state::{self, HubConfig};
use crate::tls;

/// The `POST /enroll` exchange must finish within this, after connecting.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const VALID_FOR: time::Duration = time::Duration::days(3650);

/// Shown when the hub refuses the token (`403`).
pub const REFUSED: &str = "token invalid, expired or already used";

/// The token from the command line: `-` means read it from `stdin`
/// (preferred: an argument is visible in `/proc/<pid>/cmdline`).
pub fn token_from_arg(arg: &str, stdin: impl std::io::Read) -> anyhow::Result<String> {
    if arg != "-" {
        return Ok(arg.to_owned());
    }
    let mut token = String::new();
    // A token is well under 1 KiB; don't read an unbounded stream.
    std::io::Read::take(stdin, 64 * 1024)
        .read_to_string(&mut token)
        .context("reading the token from stdin")?;
    let token = token.trim().to_owned();
    anyhow::ensure!(!token.is_empty(), "no token on stdin");
    Ok(token)
}

/// Enroll with `token` and write the state into `dir`. Refuses if `dir`
/// already holds an enrollment, unless `force`.
pub async fn enroll(token: &str, dir: &Path, force: bool) -> anyhow::Result<()> {
    if state::is_enrolled(dir) && !force {
        anyhow::bail!(
            "{} already holds an enrollment; pass --force to replace it",
            dir.display()
        );
    }
    let token = EnrollToken::decode(token)?;
    anyhow::ensure!(
        state::is_fingerprint(&token.hub_fingerprint),
        "enrollment token has an invalid hub fingerprint"
    );
    anyhow::ensure!(
        !token.hub_urls.is_empty(),
        "enrollment token has no hub URLs"
    );

    // The key exists before the hub is contacted; nothing is saved until it says yes.
    let (cert_pem, cert_der, key) = new_identity(&crate::info::hostname(Path::new("/")))?;
    let config = Arc::new(tls::client_config(
        &cert_der,
        &key.serialize_der(),
        &token.hub_fingerprint,
    )?);

    let mut failures = Vec::new();
    let mut accepted = None;
    for raw in &token.hub_urls {
        match try_hub(raw, config.clone(), &token).await {
            Ok(Outcome::Enrolled) => {
                accepted = Some(raw);
                break;
            }
            Ok(Outcome::Refused(msg)) => anyhow::bail!("{raw}: {msg}"),
            Err(e) => {
                tracing::warn!("enroll via {raw}: {e:#}");
                failures.push(format!("{raw}: {e:#}"));
            }
        }
    }
    let Some(url) = accepted else {
        anyhow::bail!("no hub URL worked:\n  {}", failures.join("\n  "));
    };

    let hub = HubConfig {
        hub_urls: token.hub_urls.clone(),
        hub_fingerprint: token.hub_fingerprint.clone(),
        host_id: token.host_id.clone(),
    };
    state::save(dir, &hub, &cert_pem, &key.serialize_pem())?;
    tracing::info!(
        "enrolled as host {} via {url}; state in {}",
        token.host_id,
        dir.display()
    );
    Ok(())
}

enum Outcome {
    Enrolled,
    /// The hub answered but said no: other URLs reach the same hub, so stop.
    Refused(String),
}

async fn try_hub(
    raw: &str,
    config: Arc<rustls::ClientConfig>,
    token: &EnrollToken,
) -> anyhow::Result<Outcome> {
    let url = Url::parse(raw).context("invalid URL")?;
    let enroll_url = url.join("enroll").context("invalid URL")?;
    let stream = tls::connect(&url, config).await?;
    let exchange = async {
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .context("HTTP handshake")?;
        tokio::spawn(conn);
        let body = json!({ "host_id": token.host_id, "secret": token.secret }).to_string();
        let req = Request::post(enroll_url.path())
            .header(header::HOST, host_header(&url))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(body)))?;
        let res = sender.send_request(req).await.context("POST /enroll")?;
        let status = res.status();
        // Drain the body so the connection closes cleanly.
        let _ = res.into_body().collect().await;
        anyhow::Ok(status)
    };
    let status = tokio::time::timeout(REQUEST_TIMEOUT, exchange)
        .await
        .context("POST /enroll timed out")??;
    match status {
        StatusCode::OK => Ok(Outcome::Enrolled),
        StatusCode::FORBIDDEN => Ok(Outcome::Refused(REFUSED.to_owned())),
        StatusCode::TOO_MANY_REQUESTS => Ok(Outcome::Refused(
            "too many failed enrollments from this address; try again in 15 minutes".to_owned(),
        )),
        other => anyhow::bail!("hub answered {other}"),
    }
}

/// `host[:port]` for the `Host` header.
pub(crate) fn host_header(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_owned(),
    }
}

/// A new EC P-384 key and a self-signed certificate for it, valid 10 years,
/// with CN = `hostname`. Returns the certificate as PEM and DER.
fn new_identity(hostname: &str) -> anyhow::Result<(String, Vec<u8>, KeyPair)> {
    let mut params = CertificateParams::default();
    params.distinguished_name.push(DnType::CommonName, hostname);
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + VALID_FOR;
    let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384)?;
    let cert = params.self_signed(&key).context("self-signing")?;
    Ok((cert.pem(), cert.der().to_vec(), key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_p384_with_hostname_cn() {
        let (pem, der, key) = new_identity("host-a").unwrap();
        assert!(key.is_compatible(&PKCS_ECDSA_P384_SHA384));
        assert!(pem.starts_with("-----BEGIN CERTIFICATE-----"));
        // The CN is in the DER as a UTF8String/PrintableString.
        assert!(der.windows(6).any(|w| w == b"host-a"));
    }
}
