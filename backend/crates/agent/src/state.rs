//! The agent's state directory: `agent.crt`, `agent.key` (0600) and
//! `hub.toml` (hub URLs, pinned hub fingerprint, host id).

use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::Context;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde::{Deserialize, Serialize};

pub const DEFAULT_DIR: &str = "/var/lib/incus-ui-agent";
pub const CERT_FILE: &str = "agent.crt";
pub const KEY_FILE: &str = "agent.key";
pub const HUB_FILE: &str = "hub.toml";

/// Contents of `hub.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HubConfig {
    /// Base URLs of the hub's agent listener, tried in order.
    pub hub_urls: Vec<String>,
    /// Lowercase hex SHA-256 of the hub's DER certificate.
    pub hub_fingerprint: String,
    pub host_id: String,
}

/// An enrolled agent: where the hub is and the client identity to use.
#[derive(Clone)]
pub struct State {
    pub hub: HubConfig,
    pub cert_der: Vec<u8>,
    /// PKCS#8 DER.
    pub key_der: Vec<u8>,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("hub", &self.hub)
            .finish_non_exhaustive()
    }
}

/// Whether `s` is a fingerprint as the hub writes it: 64 lowercase hex chars.
pub fn is_fingerprint(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether `dir` holds any part of an enrollment.
pub fn is_enrolled(dir: &Path) -> bool {
    [CERT_FILE, KEY_FILE, HUB_FILE]
        .iter()
        .any(|f| dir.join(f).symlink_metadata().is_ok())
}

/// Load the state in `dir`; `None` if there is no `hub.toml` (not enrolled).
pub fn load(dir: &Path) -> anyhow::Result<Option<State>> {
    let hub_path = dir.join(HUB_FILE);
    let text = match std::fs::read_to_string(&hub_path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", hub_path.display())),
    };
    let hub: HubConfig =
        toml::from_str(&text).with_context(|| format!("parsing {}", hub_path.display()))?;
    anyhow::ensure!(
        is_fingerprint(&hub.hub_fingerprint),
        "{}: hub_fingerprint is not 64 lowercase hex chars",
        hub_path.display()
    );
    let cert_path = dir.join(CERT_FILE);
    let key_path = dir.join(KEY_FILE);
    let cert = CertificateDer::from_pem_file(&cert_path)
        .with_context(|| format!("reading {}", cert_path.display()))?;
    let PrivateKeyDer::Pkcs8(key) = PrivateKeyDer::from_pem_file(&key_path)
        .with_context(|| format!("reading {}", key_path.display()))?
    else {
        anyhow::bail!("{} is not a PKCS#8 key", key_path.display());
    };
    Ok(Some(State {
        hub,
        cert_der: cert.to_vec(),
        key_der: key.secret_pkcs8_der().to_vec(),
    }))
}

/// Write a new enrollment into `dir` (created 0700): the key (0600), the
/// certificate (0600) and `hub.toml` last, each through a temporary file and
/// a rename so an existing enrollment is only replaced whole-file.
pub fn save(dir: &Path, hub: &HubConfig, cert_pem: &str, key_pem: &str) -> anyhow::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    std::fs::set_permissions(dir, Permissions::from_mode(0o700))
        .with_context(|| format!("restricting {}", dir.display()))?;
    let hub_toml = toml::to_string(hub).context("serializing hub.toml")?;
    write_replace(&dir.join(KEY_FILE), key_pem.as_bytes())?;
    write_replace(&dir.join(CERT_FILE), cert_pem.as_bytes())?;
    write_replace(&dir.join(HUB_FILE), hub_toml.as_bytes())?;
    Ok(())
}

/// Write `bytes` to a new 0600 temporary file next to `path`, then rename it
/// over `path`.
fn write_replace(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let tmp = tmp_path(path);
    match std::fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("removing {}", tmp.display())),
    }
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("creating {}", tmp.display()))?;
    f.write_all(bytes)
        .and_then(|()| f.sync_all())
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    // Else the new name can be lost with the power.
    let dir = path.parent().unwrap_or(Path::new("."));
    File::open(dir)
        .and_then(|dir| dir.sync_all())
        .with_context(|| format!("writing {}", dir.display()))
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_shape() {
        assert!(is_fingerprint(&"ab".repeat(32)));
        assert!(!is_fingerprint(&"AB".repeat(32)));
        assert!(!is_fingerprint(&"ab".repeat(31)));
        assert!(!is_fingerprint(&"zz".repeat(32)));
    }

    /// Taken for "not enrolled", the agent would end as if all were well.
    #[test]
    fn a_state_that_cant_be_read_is_an_error() {
        let dir = std::env::temp_dir().join(format!("incus-ui-state-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(HUB_FILE)).unwrap();
        let loaded = load(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        let error = loaded.unwrap_err().to_string();
        assert!(error.contains(HUB_FILE), "{error}");
    }
}
