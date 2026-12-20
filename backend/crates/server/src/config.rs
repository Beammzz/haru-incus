//! Hub configuration, read from a TOML file.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;
use url::Url;

/// Hub settings. `bind`, `agent_bind`, `public_origin` and `data_dir` are required.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Address of the web UI and API.
    pub bind: SocketAddr,
    /// Address the agents connect to.
    pub agent_bind: SocketAddr,
    /// URLs an agent may use to reach `agent_bind`.
    #[serde(default)]
    pub agent_urls: Vec<Url>,
    /// Public URL of the web UI (used for cookies and origin checks).
    pub public_origin: Url,
    /// Reverse proxies whose `X-Forwarded-For` is trusted.
    #[serde(default)]
    pub trusted_proxies: Vec<IpAddr>,
    /// Directory for the database and the agent identity.
    pub data_dir: PathBuf,
    /// Built Flutter web app to serve, if any.
    #[serde(default)]
    pub web_dir: Option<PathBuf>,
}

impl Config {
    /// Read and parse the TOML file at `path`.
    pub fn load(path: &Path) -> anyhow::Result<Config> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("parsing config {}", path.display()))
    }

    fn parse(text: &str) -> anyhow::Result<Config> {
        Ok(toml::from_str(text)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"
bind = "127.0.0.1:8484"
agent_bind = "0.0.0.0:8485"
agent_urls = ["https://hub.example.net:8485", "https://hub2.example.net:8485"]
public_origin = "https://incus.example.net"
trusted_proxies = ["127.0.0.1", "::1"]
data_dir = "/var/lib/incus-ui"
web_dir = "/usr/share/incus-ui/web"
"#;

    #[test]
    fn config_parses_full_example() {
        let c = Config::parse(FULL).unwrap();
        assert_eq!(c.bind, "127.0.0.1:8484".parse().unwrap());
        assert_eq!(c.agent_bind, "0.0.0.0:8485".parse().unwrap());
        assert_eq!(c.agent_urls.len(), 2);
        assert_eq!(c.agent_urls[0].as_str(), "https://hub.example.net:8485/");
        assert_eq!(c.public_origin.as_str(), "https://incus.example.net/");
        assert_eq!(
            c.trusted_proxies,
            [
                "127.0.0.1".parse::<std::net::IpAddr>().unwrap(),
                "::1".parse().unwrap()
            ]
        );
        assert_eq!(c.data_dir, std::path::PathBuf::from("/var/lib/incus-ui"));
        assert_eq!(c.web_dir, Some("/usr/share/incus-ui/web".into()));
    }

    #[test]
    fn config_rejects_missing_bind() {
        let without_bind = FULL.replace("bind = \"127.0.0.1:8484\"\n", "");
        let err = Config::parse(&without_bind).unwrap_err();
        assert!(format!("{err:#}").contains("bind"), "{err:#}");
    }
}
