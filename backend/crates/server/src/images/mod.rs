//! The images a host can get from the public image server, and
//! `GET /api/v1/hosts/{host}/images`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use tokio::sync::watch;
use tokio::time::Instant;
use url::Url;

use crate::app::AppState;
use crate::error::{ApiError, ErrorResponse};
use crate::fetch::{Fetch, FetchError};
use crate::instances::target;
use crate::keys::extract::{Allow, ReadInstances};
use catalog::{Catalog, LinuxImage};

pub mod catalog;
pub mod create;
pub mod from_iso;

/// The public image server.
pub const SERVER: &str = "https://images.linuxcontainers.org";
const LIST: &str = "/streams/v1/images.json";
const MAX_LIST: usize = 16 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);
const KEPT: Duration = Duration::from_secs(6 * 60 * 60);
const RETRY: Duration = Duration::from_secs(5 * 60);
/// How long a request waits for the first list. The app gives up after 30 s.
const WAIT: Duration = Duration::from_secs(20);

/// A read that is running: `None` until it ends, then its list, if it got one.
type Reading = watch::Receiver<Option<Option<Arc<Catalog>>>>;

/// The image list, read on the first request and then kept.
pub struct Images {
    source: Arc<Source>,
    /// How long a read may take ([`TIMEOUT`]; tests lower it).
    pub timeout: Duration,
    /// How long a request waits for the first list ([`WAIT`]; tests lower it).
    pub wait: Duration,
}

/// What a running read shares with the requests.
struct Source {
    base: Url,
    fetch: Fetch,
    state: Mutex<Cached>,
}

#[derive(Default)]
struct Cached {
    /// The list and when to read it again.
    list: Option<(Arc<Catalog>, Instant)>,
    reading: Option<Reading>,
}

impl Images {
    pub fn new(base: Url) -> Self {
        Self {
            source: Arc::new(Source {
                base,
                fetch: Fetch::default(),
                state: Mutex::default(),
            }),
            timeout: TIMEOUT,
            wait: WAIT,
        }
    }

    /// The list. An old one is given at once and read again beside the caller.
    /// Without one, the caller waits for the read, but not as long as it may
    /// take.
    pub async fn catalog(&self) -> Result<Arc<Catalog>, ApiError> {
        let mut reading = {
            let mut state = self.source.state.lock().unwrap();
            if let Some((catalog, again)) = &state.list
                && Instant::now() < *again
            {
                return Ok(catalog.clone());
            }
            // A read that panicked has dropped its sender.
            let running = state.reading.take().filter(|r| r.has_changed().is_ok());
            let reading = running.unwrap_or_else(|| self.read());
            state.reading = Some(reading.clone());
            if let Some((old, _)) = &state.list {
                return Ok(old.clone());
            }
            reading
        };
        let ended = tokio::time::timeout(self.wait, reading.wait_for(Option::is_some)).await;
        let catalog = match ended {
            Ok(Ok(result)) => result.clone().flatten(),
            _ => None,
        };
        catalog.ok_or_else(|| ApiError {
            status: StatusCode::BAD_GATEWAY,
            code: "registry_error",
            message: "can't read the image server".into(),
        })
    }

    /// Start a read in a task of its own, so it ends and is noted even when
    /// every request that wanted it is gone.
    fn read(&self) -> Reading {
        let (done, reading) = watch::channel(None);
        let source = self.source.clone();
        let timeout = self.timeout;
        tokio::spawn(async move {
            let read = source.read(timeout).await.map(Arc::new);
            let mut state = source.state.lock().unwrap();
            match &read {
                Ok(catalog) => state.list = Some((catalog.clone(), Instant::now() + KEPT)),
                Err(_) => {
                    if let Some((_, again)) = &mut state.list {
                        *again = Instant::now() + RETRY;
                    }
                }
            }
            state.reading = None;
            // Nobody may be waiting.
            let _ = done.send(Some(read.ok()));
        });
        reading
    }
}

impl Source {
    async fn read(&self, timeout: Duration) -> Result<Catalog, FetchError> {
        let url = self.base.join(LIST).map_err(|_| FetchError::BadReply)?;
        let body = self.fetch.get(&url, MAX_LIST, timeout).await?;
        catalog::parse(&body)
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/hosts/{host}/images", get(list))
}

/// `GET /api/v1/hosts/{host}/images` → `[LinuxImage]`, those for the host's
/// architecture.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/images",
    operation_id = "listLinuxImages",
    summary = "Images a new container or VM can be created from",
    tag = "hosts",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    responses(
        (status = 200, description = "The images for the host's architecture, by system, then release (newest first) and variant", body = Vec<LinuxImage>),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "The image server's list can't be read (`registry_error`)", body = ErrorResponse),
    ),
)]
async fn list(
    State(state): State<AppState>,
    _caller: Allow<ReadInstances>,
    Path(host): Path<String>,
) -> Result<Json<Vec<LinuxImage>>, ApiError> {
    target::check_host(&state, &host).await?;
    // An online host has said hello.
    let hello = state.registry.host(&host).and_then(|h| h.hello);
    let arch = hello.ok_or(ApiError::HOST_OFFLINE)?.arch;
    Ok(Json(state.images.catalog().await?.for_arch(&arch)))
}
