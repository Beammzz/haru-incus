//! An instance under another name, as a job.

pub mod rename;

use axum::Router;
use axum::routing::post;

use crate::app::AppState;

pub fn routes() -> Router<AppState> {
    let rename = "/api/v1/hosts/{host}/instances/{name}/rename";
    Router::new().route(rename, post(rename::rename))
}
