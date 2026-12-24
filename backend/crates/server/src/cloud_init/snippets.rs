//! `/api/v1/cloud-init/snippets`: named copies of a cloud-init text, for every
//! host. A text is checked as `user_data` is at a create, and no error quotes it.

use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::session::unix;
use crate::cloud_init;
use crate::error::{ApiError, ErrorResponse};
use crate::keys::extract::{Allow, ReadSnippets, WriteSnippets};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/cloud-init/snippets", get(list).post(create))
        .route(
            "/api/v1/cloud-init/snippets/{id}",
            get(show).put(update).delete(remove),
        )
}

/// A snippet as listed, without its text.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
pub struct SnippetSummary {
    id: i64,
    name: String,
    /// Unix seconds.
    updated_at: i64,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
pub struct Snippet {
    id: i64,
    name: String,
    text: String,
    /// Unix seconds.
    updated_at: i64,
}

#[derive(Deserialize, ToSchema)]
pub struct SnippetRequest {
    /// 1 to 60 characters, no control characters. Spaces around it are cut off.
    name: String,
    /// Cloud-init's user data, at most 64 KiB.
    text: String,
}

/// The trimmed name and the text of a body that may be stored.
fn checked(
    body: Result<Json<SnippetRequest>, JsonRejection>,
) -> Result<(String, String), ApiError> {
    // Never with the rejection's own text, which can quote the body.
    let Ok(Json(req)) = body else {
        return Err(ApiError::bad_request(
            "expected {\"name\": string, \"text\": string}",
        ));
    };
    let name = req.name.trim();
    if !(1..=60).contains(&name.chars().count()) || name.chars().any(char::is_control) {
        return Err(ApiError::bad_request(
            "name: 1 to 60 characters, no control characters",
        ));
    }
    cloud_init::check(&req.text).map_err(|e| ApiError::bad_request(format!("text: {e}")))?;
    Ok((name.to_owned(), req.text))
}

/// An id that is no number names no snippet either.
fn known(id: Result<Path<i64>, PathRejection>) -> Result<i64, ApiError> {
    id.map(|Path(id)| id)
        .map_err(|_| ApiError::SNIPPET_NOT_FOUND)
}

/// The database keeps names apart, also between two writes at once.
fn write_error(err: sqlx::Error) -> ApiError {
    match err.as_database_error() {
        Some(db) if db.is_unique_violation() => ApiError::SNIPPET_EXISTS,
        _ => err.into(),
    }
}

/// `GET /api/v1/cloud-init/snippets` → `[{id, name, updated_at}]`, by name, ignoring case.
#[utoipa::path(
    get,
    path = "/api/v1/cloud-init/snippets",
    operation_id = "listSnippets",
    summary = "List the cloud-init snippets",
    tag = "cloud-init",
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 200, description = "The snippets by name (ignoring case), without their texts", body = Vec<SnippetSummary>),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
    ),
)]
async fn list(
    State(state): State<AppState>,
    _caller: Allow<ReadSnippets>,
) -> Result<Json<Vec<SnippetSummary>>, ApiError> {
    let rows = sqlx::query_as(
        "SELECT id, name, updated_at FROM cloud_init_snippets ORDER BY name COLLATE NOCASE, name",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows))
}

/// `POST /api/v1/cloud-init/snippets {name, text}` → `201 Snippet`.
#[utoipa::path(
    post,
    path = "/api/v1/cloud-init/snippets",
    operation_id = "createSnippet",
    summary = "Save a cloud-init snippet",
    tag = "cloud-init",
    security(("bearer" = []), ("cookie" = [])),
    request_body = SnippetRequest,
    responses(
        (status = 201, description = "The saved snippet", body = Snippet),
        (status = 400, description = "Bad name, text or body", body = ErrorResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 409, description = "A snippet with that name exists", body = ErrorResponse),
    ),
)]
async fn create(
    State(state): State<AppState>,
    _caller: Allow<WriteSnippets>,
    body: Result<Json<SnippetRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<Snippet>), ApiError> {
    let (name, text) = checked(body)?;
    let updated_at = unix(state.clock.now());
    let id =
        sqlx::query("INSERT INTO cloud_init_snippets (name, text, updated_at) VALUES (?, ?, ?)")
            .bind(&name)
            .bind(&text)
            .bind(updated_at)
            .execute(&state.db)
            .await
            .map_err(write_error)?
            .last_insert_rowid();
    let snippet = Snippet {
        id,
        name,
        text,
        updated_at,
    };
    Ok((StatusCode::CREATED, Json(snippet)))
}

/// `GET /api/v1/cloud-init/snippets/{id}` → `Snippet`.
#[utoipa::path(
    get,
    path = "/api/v1/cloud-init/snippets/{id}",
    operation_id = "getSnippet",
    summary = "Show a cloud-init snippet",
    tag = "cloud-init",
    security(("bearer" = []), ("cookie" = [])),
    params(("id" = i64, Path, description = "Snippet id")),
    responses(
        (status = 200, description = "The snippet", body = Snippet),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 404, description = "No such snippet", body = ErrorResponse),
    ),
)]
async fn show(
    State(state): State<AppState>,
    _caller: Allow<ReadSnippets>,
    id: Result<Path<i64>, PathRejection>,
) -> Result<Json<Snippet>, ApiError> {
    let row =
        sqlx::query_as("SELECT id, name, text, updated_at FROM cloud_init_snippets WHERE id = ?")
            .bind(known(id)?)
            .fetch_optional(&state.db)
            .await?;
    Ok(Json(row.ok_or(ApiError::SNIPPET_NOT_FOUND)?))
}

/// `PUT /api/v1/cloud-init/snippets/{id} {name, text}` → `Snippet`.
#[utoipa::path(
    put,
    path = "/api/v1/cloud-init/snippets/{id}",
    operation_id = "updateSnippet",
    summary = "Change a cloud-init snippet",
    tag = "cloud-init",
    security(("bearer" = []), ("cookie" = [])),
    params(("id" = i64, Path, description = "Snippet id")),
    request_body = SnippetRequest,
    responses(
        (status = 200, description = "The changed snippet", body = Snippet),
        (status = 400, description = "Bad name, text or body", body = ErrorResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such snippet", body = ErrorResponse),
        (status = 409, description = "Another snippet has that name", body = ErrorResponse),
    ),
)]
async fn update(
    State(state): State<AppState>,
    _caller: Allow<WriteSnippets>,
    id: Result<Path<i64>, PathRejection>,
    body: Result<Json<SnippetRequest>, JsonRejection>,
) -> Result<Json<Snippet>, ApiError> {
    let id = known(id)?;
    let (name, text) = checked(body)?;
    let updated_at = unix(state.clock.now());
    let done = sqlx::query(
        "UPDATE cloud_init_snippets SET name = ?, text = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&name)
    .bind(&text)
    .bind(updated_at)
    .bind(id)
    .execute(&state.db)
    .await
    .map_err(write_error)?;
    if done.rows_affected() == 0 {
        return Err(ApiError::SNIPPET_NOT_FOUND);
    }
    Ok(Json(Snippet {
        id,
        name,
        text,
        updated_at,
    }))
}

/// `DELETE /api/v1/cloud-init/snippets/{id}` → `204`.
#[utoipa::path(
    delete,
    path = "/api/v1/cloud-init/snippets/{id}",
    operation_id = "deleteSnippet",
    summary = "Delete a cloud-init snippet",
    tag = "cloud-init",
    security(("bearer" = []), ("cookie" = [])),
    params(("id" = i64, Path, description = "Snippet id")),
    responses(
        (status = 204, description = "The snippet is gone"),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such snippet", body = ErrorResponse),
    ),
)]
async fn remove(
    State(state): State<AppState>,
    _caller: Allow<WriteSnippets>,
    id: Result<Path<i64>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let done = sqlx::query("DELETE FROM cloud_init_snippets WHERE id = ?")
        .bind(known(id)?)
        .execute(&state.db)
        .await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::SNIPPET_NOT_FOUND);
    }
    Ok(StatusCode::NO_CONTENT)
}
