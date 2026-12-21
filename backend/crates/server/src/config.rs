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
    /// Built Flutter web app (`flutter build web --no-web-resources-cdn`) to
    /// serve at `/`, if any. Without it the hub serves no web app.
    #[serde(default)]
    pub web_dir: Option<PathBuf>,
    /// Serve the reverse-proxy diagnostics (`/diag`, `/api/v1/diag/*`, behind
    /// sign-in). Off by default: without it those routes do not exist.
    #[serde(default)]
    pub diag: bool,
}

impl Config {
    /// Read and parse the TOML file at `path`.
    pub fn load(path: &Path) -> anyhow::Result<Config> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("parsing config {}", path.display()))
    }

    fn parse(text: &str) -> anyhow::Result<Config> {
        let config: Config = toml::from_str(text)?;
        config.check_agent_urls()?;
        Ok(config)
    }

    /// Agents get these in their enrollment token and add `/enroll` and
    /// `/agent` themselves, so each must be a plain `https://host[:port]/`.
    fn check_agent_urls(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.agent_urls.is_empty(),
            "agent_urls: give at least one URL agents can reach agent_bind at, \
             for example [\"https://192.0.2.10:8485\"]"
        );
        for url in &self.agent_urls {
            let bad = |why: &str| anyhow::anyhow!("agent_urls: {url} {why}");
            if url.scheme() != "https" {
                return Err(bad("must use https"));
            }
            if url.host_str().is_none_or(str::is_empty) {
                return Err(bad("has no host"));
            }
            if !url.username().is_empty() || url.password().is_some() {
                return Err(bad("must not contain a user or password"));
            }
            if url.query().is_some() {
                return Err(bad("must not have a query"));
            }
            if url.fragment().is_some() {
                return Err(bad("must not have a fragment"));
            }
            if url.path() != "/" {
                return Err(bad(
                    "must not have a path (the hub serves /enroll and /agent at the root)",
                ));
            }
        }
        Ok(())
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
diag = true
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
        assert!(c.diag);
    }

    #[test]
    fn diag_is_off_unless_asked_for() {
        let without = FULL.replace("diag = true\n", "");
        assert!(!Config::parse(&without).unwrap().diag);
    }

    #[test]
    fn config_rejects_bad_agent_urls() {
        let cases = [
            ("agent_urls = []", "at least one"),
            ("agent_urls = [\"http://hub.example.net:8485\"]", "https"),
            (
                "agent_urls = [\"https://u:p@hub.example.net:8485\"]",
                "user",
            ),
            (
                "agent_urls = [\"https://hub.example.net:8485/?a=1\"]",
                "query",
            ),
            (
                "agent_urls = [\"https://hub.example.net:8485/#x\"]",
                "fragment",
            ),
            (
                "agent_urls = [\"https://hub.example.net:8485/hub/\"]",
                "path",
            ),
        ];
        let line = FULL.lines().find(|l| l.starts_with("agent_urls")).unwrap();
        for (urls, want) in cases {
            let err = Config::parse(&FULL.replace(line, urls)).unwrap_err();
            let err = format!("{err:#}");
            assert!(
                err.contains("agent_urls") && err.contains(want),
                "{urls}: {err}"
            );
        }
        let without = FULL.replace(line, "");
        assert!(format!("{:#}", Config::parse(&without).unwrap_err()).contains("at least one"));
    }

    #[test]
    fn config_rejects_missing_bind() {
        let without_bind = FULL.replace("bind = \"127.0.0.1:8484\"\n", "");
        let err = Config::parse(&without_bind).unwrap_err();
        assert!(format!("{err:#}").contains("bind"), "{err:#}");
    }
}
