//! An instance under another name, a copy of it, or the instance on another
//! storage pool, each as a job. And an instance out to a file, and back.

pub mod backup;
pub mod copy;
pub mod migrate;
pub mod pool;
pub mod rename;

use axum::Router;
use axum::routing::{get, post, put};

use crate::app::AppState;

pub fn routes() -> Router<AppState> {
    let rename = "/api/v1/hosts/{host}/instances/{name}/rename";
    let copy = "/api/v1/hosts/{host}/instances/{name}/copy";
    let migrate = "/api/v1/hosts/{host}/instances/{name}/migrate";
    let pool = "/api/v1/hosts/{host}/instances/{name}/pool";
    let export = "/api/v1/hosts/{host}/instances/{name}/export";
    let import = "/api/v1/hosts/{host}/instance-imports/{name}";
    Router::new()
        .route(export, get(backup::export))
        .route(import, put(backup::import))
        .route(rename, post(rename::rename))
        .route(copy, post(copy::copy))
        .route(migrate, post(migrate::migrate))
        .route(pool, post(pool::move_to_pool))
}
