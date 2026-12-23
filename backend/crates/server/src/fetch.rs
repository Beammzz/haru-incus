//! Reading a file from an outside web server: bounded in size and time, and
//! without redirects.

use std::sync::OnceLock;
use std::time::Duration;

use reqwest::{Client, StatusCode, redirect};
use url::{Position, Url};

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
    /// The body of `url`, at most `max` bytes, all within `timeout`. Why it
    /// failed is logged here.
    pub async fn get(
        &self,
        url: &Url,
        max: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, FetchError> {
        self.read(url, max, timeout).await.map_err(|(err, cause)| {
            // Without the query.
            tracing::warn!("fetch {}: {cause}", &url[..Position::AfterPath]);
            err
        })
    }

    /// [`Fetch::get`], with the cause of a failure.
    async fn read(
        &self,
        url: &Url,
        max: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, (FetchError, String)> {
        let request = self.client()?.get(url.clone()).timeout(timeout);
        let mut res = request.send().await.map_err(unreachable)?;
        let status = res.status();
        if status != StatusCode::OK {
            let err = if status == StatusCode::NOT_FOUND {
                FetchError::NotFound
            } else {
                FetchError::BadReply
            };
            return Err((err, format!("status {status}")));
        }
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(unreachable)? {
            if body.len() + chunk.len() > max {
                return Err((FetchError::TooLarge, format!("over {max} bytes")));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    fn client(&self) -> Result<&Client, (FetchError, String)> {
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

fn unreachable(err: reqwest::Error) -> (FetchError, String) {
    // The URL, which may have a query, is not repeated.
    let cause = format!("{:#}", anyhow::Error::new(err.without_url()));
    (FetchError::Unreachable, cause)
}
