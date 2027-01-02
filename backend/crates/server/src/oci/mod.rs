//! OCI containers: image references, registry digests, creating, updating and
//! rolling back one, rebuilding an instance as an update does it, and `/api/v1/registries`.

pub mod create;
pub mod exclusive;
pub mod image;
pub mod lock;
pub mod options;
pub mod parking;
pub mod rebuild;
pub mod registry;
pub mod rollback;
pub mod steps;
pub mod swap;
pub mod update;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use utoipa::ToSchema;

use crate::app::AppState;
use crate::error::{ApiError, ErrorResponse};
use crate::keys::extract::{Allow, ReadInstances};

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/registries", get(list))
}

/// The URL of the registry `name`, if the hub knows it.
async fn registry_url(state: &AppState, name: &str) -> Result<Option<String>, ApiError> {
    let url = sqlx::query_scalar("SELECT url FROM registries WHERE name = ?")
        .bind(name)
        .fetch_optional(&state.db)
        .await?;
    Ok(url)
}

/// A registry images can come from.
#[derive(Serialize, ToSchema)]
pub struct Registry {
    pub name: String,
}

/// `GET /api/v1/registries` → `[Registry]`, by name.
#[utoipa::path(
    get,
    path = "/api/v1/registries",
    operation_id = "listRegistries",
    summary = "List the OCI registries",
    tag = "registries",
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 200, description = "The registries, by name", body = Vec<Registry>),
        (status = 401, description = "Not signed in", body = ErrorResponse),
    ),
)]
async fn list(
    State(state): State<AppState>,
    _caller: Allow<ReadInstances>,
) -> Result<Json<Vec<Registry>>, ApiError> {
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM registries ORDER BY name")
        .fetch_all(&state.db)
        .await?;
    Ok(Json(
        names.into_iter().map(|name| Registry { name }).collect(),
    ))
}
