//! The images a host can get from the public image server, and
//! `GET /api/v1/hosts/{host}/images`.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use tokio::sync::Mutex;
use tokio::time::Instant;
use url::Url;

use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::fetch::{Fetch, FetchError};
use crate::instances::target;
use catalog::{Catalog, LinuxImage};

pub mod catalog;
pub mod create;

/// The public image server.
pub const SERVER: &str = "https://images.linuxcontainers.org";
const LIST: &str = "/streams/v1/images.json";
const MAX_LIST: usize = 16 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);
const KEPT: Duration = Duration::from_secs(6 * 60 * 60);
const RETRY: Duration = Duration::from_secs(5 * 60);

/// The image list, read on the first request and then kept.
pub struct Images {
    base: Url,
    fetch: Fetch,
    /// The list and when to read it again. Locked over a read, so requests at
    /// the same time share it.
    list: Mutex<Option<(Arc<Catalog>, Instant)>>,
}

impl Images {
    pub fn new(base: Url) -> Self {
        Self {
            base,
            fetch: Fetch::default(),
            list: Mutex::default(),
        }
    }

    /// The list, read again when it is old. A read that fails keeps the old one.
    pub async fn catalog(&self) -> Result<Arc<Catalog>, ApiError> {
        let mut list = self.list.lock().await;
        if let Some((catalog, again)) = list.as_ref()
            && Instant::now() < *again
        {
            return Ok(catalog.clone());
        }
        let (catalog, kept) = match self.read().await {
            Ok(catalog) => (Arc::new(catalog), KEPT),
            Err(err) => {
                tracing::warn!("image list: {err}");
                let Some((old, _)) = list.as_ref() else {
                    return Err(ApiError {
                        status: StatusCode::BAD_GATEWAY,
                        code: "registry_error",
                        message: "can't read the image server".into(),
                    });
                };
                (old.clone(), RETRY)
            }
        };
        *list = Some((catalog.clone(), Instant::now() + kept));
        Ok(catalog)
    }

    async fn read(&self) -> Result<Catalog, FetchError> {
        let url = self.base.join(LIST).map_err(|_| FetchError::BadReply)?;
        let body = self.fetch.get(&url, MAX_LIST, TIMEOUT).await?;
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
    _user: AuthUser,
    Path(host): Path<String>,
) -> Result<Json<Vec<LinuxImage>>, ApiError> {
    target::check_host(&state, &host).await?;
    // An online host has said hello.
    let hello = state.registry.host(&host).and_then(|h| h.hello);
    let arch = hello.ok_or(ApiError::HOST_OFFLINE)?.arch;
    Ok(Json(state.images.catalog().await?.for_arch(&arch)))
}
