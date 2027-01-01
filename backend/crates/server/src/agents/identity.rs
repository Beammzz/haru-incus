//! The hub's TLS identity for the agent listener: a self-signed EC P-384
//! certificate. Agents pin its SHA-256 fingerprint (from the enrollment
//! token), so it must never change once agents are enrolled: it is created
//! once and then only loaded, even if `agent_urls` changes later.

use std::fs::{File, OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use anyhow::Context;
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ECDSA_P384_SHA384};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use time::{Duration, OffsetDateTime};
use url::{Host, Url};

pub const CERT_FILE: &str = "hub.crt";
pub const KEY_FILE: &str = "hub.key";
const VALID_FOR: Duration = Duration::days(3650);

/// The hub certificate and its key, both DER (the key is PKCS#8).
#[derive(Clone)]
pub struct Identity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    /// Lowercase hex SHA-256 of `cert_der`.
    pub fingerprint: String,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("fingerprint", &self.fingerprint)
            .finish_non_exhaustive()
    }
}

impl Identity {
    /// A new self-signed certificate valid for 10 years. Its subject
    /// alternative names are the hosts of `agent_urls` (names or IPs) and
    /// `localhost`.
    pub fn generate(agent_urls: &[Url]) -> anyhow::Result<Identity> {
        let (cert, key) = new_cert(agent_urls)?;
        Ok(Identity::from_der(cert.der().to_vec(), key.serialize_der()))
    }

    fn from_der(cert_der: Vec<u8>, key_der: Vec<u8>) -> Identity {
        let fingerprint = protocol::fingerprint(&cert_der);
        Identity {
            cert_der,
            key_der,
            fingerprint,
        }
    }
}

fn new_cert(agent_urls: &[Url]) -> anyhow::Result<(rcgen::Certificate, KeyPair)> {
    let mut names: Vec<String> = agent_urls
        .iter()
        .filter_map(|u| match u.host()? {
            Host::Domain(d) => Some(d.to_owned()),
            Host::Ipv4(ip) => Some(ip.to_string()),
            Host::Ipv6(ip) => Some(ip.to_string()),
        })
        .collect();
    names.push("localhost".to_owned());
    names.sort();
    names.dedup();
    let mut params = CertificateParams::new(names).context("hub certificate names")?;
    params
        .distinguished_name
        .push(DnType::CommonName, "incus-ui hub");
    let now = OffsetDateTime::now_utc();
    params.not_before = now - Duration::days(1);
    params.not_after = now + VALID_FOR;
    let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384)?;
    let cert = params.self_signed(&key)?;
    Ok((cert, key))
}

/// Load `hub.crt` and `hub.key` from `data_dir`, or create them if neither
/// exists. If only one exists this fails rather than replace it, since a new
/// certificate would lock out every enrolled agent. The key is made (or
/// reset to) mode 0600.
pub fn load_or_create(data_dir: &Path, agent_urls: &[Url]) -> anyhow::Result<Identity> {
    let cert_path = data_dir.join(CERT_FILE);
    let key_path = data_dir.join(KEY_FILE);
    match (cert_path.exists(), key_path.exists()) {
        (true, true) => {
            std::fs::set_permissions(&key_path, Permissions::from_mode(0o600))
                .with_context(|| format!("restricting {}", key_path.display()))?;
            let cert = CertificateDer::from_pem_file(&cert_path)
                .with_context(|| format!("reading {}", cert_path.display()))?;
            let PrivateKeyDer::Pkcs8(key) = PrivateKeyDer::from_pem_file(&key_path)
                .with_context(|| format!("reading {}", key_path.display()))?
            else {
                anyhow::bail!("{} is not a PKCS#8 key", key_path.display());
            };
            Ok(Identity::from_der(
                cert.to_vec(),
                key.secret_pkcs8_der().to_vec(),
            ))
        }
        (false, false) => {
            let (cert, key) = new_cert(agent_urls)?;
            write_new(&key_path, key.serialize_pem().as_bytes(), 0o600)?;
            write_new(&cert_path, cert.pem().as_bytes(), 0o644)?;
            // Else one of the names can be lost with the power.
            File::open(data_dir)
                .and_then(|dir| dir.sync_all())
                .with_context(|| format!("writing {}", data_dir.display()))?;
            Ok(Identity::from_der(cert.der().to_vec(), key.serialize_der()))
        }
        _ => anyhow::bail!(
            "only one of {} and {} exists in {}; restore the other, or remove both \
             to make a new identity (every agent must then enroll again)",
            CERT_FILE,
            KEY_FILE,
            data_dir.display()
        ),
    }
}

/// Create `path` (it must not exist) with `mode` and write `bytes`.
fn write_new(path: &Path, bytes: &[u8], mode: u32) -> anyhow::Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    f.write_all(bytes)
        .and_then(|()| f.sync_all())
        .with_context(|| format!("writing {}", path.display()))
}
