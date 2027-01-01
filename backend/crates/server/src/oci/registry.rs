//! Asking a registry which digest a tag points to, anonymously.

use std::sync::OnceLock;
use std::time::Duration;

use axum::http::StatusCode;
use reqwest::{Client, Response, header, redirect};
use serde::Deserialize;
use url::{Host, Url};

use crate::error::ApiError;
use crate::oci::image::ImageRef;

/// The manifest kinds a tag can point to.
const ACCEPT: &str = "application/vnd.oci.image.index.v1+json, \
    application/vnd.oci.image.manifest.v1+json, \
    application/vnd.docker.distribution.manifest.list.v2+json, \
    application/vnd.docker.distribution.manifest.v2+json";

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_TOKEN_REPLY: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryError {
    NotFound,
    RateLimited,
    Unreachable,
    BadReply,
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotFound => "image not found, or it's private",
            Self::RateLimited => "the registry's rate limit is reached; try again later",
            Self::Unreachable => "can't reach the registry",
            Self::BadReply => "unexpected reply from the registry",
        })
    }
}

impl std::error::Error for RegistryError {}

impl From<RegistryError> for ApiError {
    fn from(err: RegistryError) -> Self {
        let (status, code) = match err {
            RegistryError::NotFound => (StatusCode::NOT_FOUND, "image_not_found"),
            RegistryError::RateLimited => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            RegistryError::Unreachable | RegistryError::BadReply => {
                (StatusCode::BAD_GATEWAY, "registry_error")
            }
        };
        Self {
            status,
            code,
            message: err.to_string().into(),
        }
    }
}

/// The registry client.
#[derive(Default)]
pub struct Registries {
    /// Built on first use: it fails on a system without TLS roots, which must
    /// not stop the hub from starting.
    client: OnceLock<Client>,
}

impl Registries {
    /// The digest of `image`'s tag. `server` is the `registries.url` of its registry.
    pub async fn digest(&self, server: &Url, image: &ImageRef) -> Result<String, RegistryError> {
        let base = api_base(server);
        let url = base
            .join(&format!("/v2/{}/manifests/{}", image.repo, image.tag))
            .map_err(|_| RegistryError::BadReply)?;
        let client = self.client()?;
        let manifest = || client.head(url.clone()).header(header::ACCEPT, ACCEPT);
        let mut res = manifest().send().await.map_err(unreachable)?;
        if res.status() == StatusCode::UNAUTHORIZED {
            let token = self.token(&base, &res).await?;
            res = manifest()
                .bearer_auth(token)
                .send()
                .await
                .map_err(unreachable)?;
        }
        check(res.status())?;
        res.headers()
            .get("docker-content-digest")
            .and_then(|v| v.to_str().ok())
            .filter(|digest| is_digest(digest))
            .map(str::to_owned)
            .ok_or(RegistryError::BadReply)
    }

    /// An anonymous token from the realm that `refused` names.
    async fn token(&self, base: &Url, refused: &Response) -> Result<String, RegistryError> {
        let url = refused
            .headers()
            .get(header::WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .and_then(|challenge| token_url(base, challenge))
            .ok_or(RegistryError::BadReply)?;
        let mut res = self.client()?.get(url).send().await.map_err(unreachable)?;
        check(res.status())?;
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(unreachable)? {
            if body.len() + chunk.len() > MAX_TOKEN_REPLY {
                return Err(RegistryError::BadReply);
            }
            body.extend_from_slice(&chunk);
        }
        // Either name is allowed, and Docker Hub sends both.
        #[derive(Deserialize)]
        struct Reply {
            token: Option<String>,
            access_token: Option<String>,
        }
        let reply: Reply = serde_json::from_slice(&body).map_err(|_| RegistryError::BadReply)?;
        reply
            .token
            .or(reply.access_token)
            .ok_or(RegistryError::BadReply)
    }

    fn client(&self) -> Result<&Client, RegistryError> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        let client = Client::builder()
            .timeout(TIMEOUT)
            .redirect(redirect::Policy::none())
            // Lookups are rare: a kept connection is one the registry may be
            // closing just as it is used again.
            .pool_max_idle_per_host(0)
            .build()
            .map_err(unreachable)?;
        Ok(self.client.get_or_init(|| client))
    }
}

/// Log why, since the error the user gets doesn't say.
fn unreachable(err: reqwest::Error) -> RegistryError {
    tracing::warn!("registry: {:#}", anyhow::Error::new(err));
    RegistryError::Unreachable
}

/// Docker Hub's API is not on `docker.io`.
fn api_base(server: &Url) -> Url {
    if server.host_str() == Some("docker.io") {
        Url::parse("https://registry-1.docker.io").expect("a valid URL")
    } else {
        server.clone()
    }
}

fn check(status: StatusCode) -> Result<(), RegistryError> {
    match status {
        StatusCode::OK => Ok(()),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => {
            Err(RegistryError::NotFound)
        }
        StatusCode::TOO_MANY_REQUESTS => Err(RegistryError::RateLimited),
        _ => Err(RegistryError::BadReply),
    }
}

/// The token request for `Bearer realm="..",service="..",scope=".."`. `None`
/// if the realm is neither on the registry's own origin nor a public `https`
/// server: the hub must not be sent to one that only it can reach.
fn token_url(base: &Url, challenge: &str) -> Option<Url> {
    let mut rest = challenge.strip_prefix("Bearer ")?;
    let (mut realm, mut query) = (None, Vec::new());
    // Values are quoted and may hold commas.
    while let Some((key, tail)) = rest.split_once("=\"") {
        let (value, tail) = tail.split_once('"')?;
        match key.trim_start_matches([',', ' ']) {
            "realm" => realm = Some(Url::parse(value).ok()?),
            key @ ("service" | "scope") => query.push((key, value)),
            _ => {}
        }
        rest = tail;
    }
    let mut url = realm?;
    if url.origin() != base.origin() && !is_public(&url) {
        return None;
    }
    url.query_pairs_mut().extend_pairs(query);
    Some(url)
}

/// Whether it is `https` on the usual port of a name that could be anyone's: no
/// address, and no name of a local network.
fn is_public(url: &Url) -> bool {
    const LOCAL: [&str; 7] = [
        "localhost",
        "local",
        "internal",
        "lan",
        "home",
        "arpa",
        "localdomain",
    ];
    let Some(Host::Domain(name)) = url.host() else {
        return false;
    };
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    let last = name.rsplit_once('.').map(|(_, last)| last);
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && last.is_some_and(|last| !LOCAL.contains(&last))
}

fn is_digest(digest: &str) -> bool {
    digest.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

#[cfg(test)]
mod tests {
    use url::Url;

    use super::*;

    #[test]
    fn docker_hub_is_asked_at_registry_1() {
        let asked = |url: &str| api_base(&Url::parse(url).unwrap()).to_string();
        assert_eq!(asked("https://docker.io"), "https://registry-1.docker.io/");
        assert_eq!(asked("https://ghcr.io"), "https://ghcr.io/");
        assert_eq!(asked("http://127.0.0.1:5000"), "http://127.0.0.1:5000/");
    }

    #[test]
    fn token_url_from_the_challenge() {
        let base = Url::parse("https://ghcr.io").unwrap();
        let url = token_url(
            &base,
            r#"Bearer realm="https://ghcr.io/token",service="ghcr.io",scope="repository:owner/app:pull,push""#,
        );
        assert_eq!(
            url.unwrap().as_str(),
            "https://ghcr.io/token?service=ghcr.io&scope=repository%3Aowner%2Fapp%3Apull%2Cpush"
        );
        for refused in [
            r#"Basic realm="https://ghcr.io/token""#,
            r#"Bearer service="ghcr.io""#,
            r#"Bearer realm="http://ghcr.io/token""#,
            r#"Bearer realm="/token""#,
            r#"Bearer realm="https://192.0.2.1/token""#,
            r#"Bearer realm="https://[::1]/token""#,
            r#"Bearer realm="https://localhost/token""#,
            r#"Bearer realm="https://router.lan/token""#,
            r#"Bearer realm="https://metadata.internal./token""#,
            r#"Bearer realm="https://auth.example.com:8443/token""#,
            r#"Bearer realm="https://user@auth.example.com/token""#,
        ] {
            assert_eq!(token_url(&base, refused), None, "{refused}");
        }
        let hub = Url::parse("https://registry-1.docker.io").unwrap();
        let elsewhere = r#"Bearer realm="https://auth.docker.io/token""#;
        assert!(token_url(&hub, elsewhere).is_some());
    }

    #[test]
    fn errors_have_their_api_status_and_code() {
        for (err, status, code) in [
            (RegistryError::NotFound, 404, "image_not_found"),
            (RegistryError::RateLimited, 429, "rate_limited"),
            (RegistryError::Unreachable, 502, "registry_error"),
            (RegistryError::BadReply, 502, "registry_error"),
        ] {
            let api = ApiError::from(err);
            assert_eq!((api.status.as_u16(), api.code), (status, code));
            assert_eq!(api.message, err.to_string());
        }
    }
}
