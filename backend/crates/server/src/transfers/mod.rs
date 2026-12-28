//! An instance under another name, a copy of it, or the instance on another
//! storage pool, each as a job.

pub mod copy;
pub mod pool;
pub mod rename;

use axum::Router;
use axum::routing::post;

use crate::app::AppState;

pub fn routes() -> Router<AppState> {
    let rename = "/api/v1/hosts/{host}/instances/{name}/rename";
    let copy = "/api/v1/hosts/{host}/instances/{name}/copy";
    let pool = "/api/v1/hosts/{host}/instances/{name}/pool";
    Router::new()
        .route(rename, post(rename::rename))
        .route(copy, post(copy::copy))
        .route(pool, post(pool::move_to_pool))
}
