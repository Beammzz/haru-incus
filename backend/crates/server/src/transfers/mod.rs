//! An instance under another name, or a copy of it, each as a job.

pub mod copy;
pub mod rename;

use axum::Router;
use axum::routing::post;

use crate::app::AppState;

pub fn routes() -> Router<AppState> {
    let rename = "/api/v1/hosts/{host}/instances/{name}/rename";
    let copy = "/api/v1/hosts/{host}/instances/{name}/copy";
    Router::new()
        .route(rename, post(rename::rename))
        .route(copy, post(copy::copy))
}
