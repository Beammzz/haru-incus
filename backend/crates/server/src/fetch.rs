//! Reading a file from an outside web server: bounded in size and time, and
//! without redirects.

use std::sync::OnceLock;
use std::time::Duration;

use reqwest::{Client, StatusCode, redirect};
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchError {
    NotFound,
    Unreachable,
    TooLarge,
    BadReply,
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotFound => "not found",
            Self::Unreachable => "can't reach the server",
            Self::TooLarge => "the reply is too large",
            Self::BadReply => "unexpected reply",
        })
    }
}

impl std::error::Error for FetchError {}

#[derive(Default)]
pub struct Fetch {
    /// Built on first use: it fails on a system without TLS roots, which must
    /// not stop the hub from starting.
    client: OnceLock<Client>,
}

impl Fetch {
    /// The body of `url`, at most `max` bytes, all within `timeout`.
    pub async fn get(
        &self,
        url: &Url,
        max: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, FetchError> {
        let request = self.client()?.get(url.clone()).timeout(timeout);
        let mut res = request.send().await.map_err(unreachable)?;
        match res.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND => return Err(FetchError::NotFound),
            _ => return Err(FetchError::BadReply),
        }
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(unreachable)? {
            if body.len() + chunk.len() > max {
                return Err(FetchError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    fn client(&self) -> Result<&Client, FetchError> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        let client = Client::builder()
            .redirect(redirect::Policy::none())
            // Reads are rare: a kept connection is one the server may be
            // closing just as it is used again.
            .pool_max_idle_per_host(0)
            .build()
            .map_err(unreachable)?;
        Ok(self.client.get_or_init(|| client))
    }
}

/// Log why, since the error the user gets doesn't say.
fn unreachable(err: reqwest::Error) -> FetchError {
    tracing::warn!("fetch: {:#}", anyhow::Error::new(err));
    FetchError::Unreachable
}
