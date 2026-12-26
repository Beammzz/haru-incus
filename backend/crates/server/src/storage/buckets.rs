//! S3 buckets and their keys. The writes of a bucket are jobs; those of a key
//! answer at once, as a job can't hand over a secret. A secret key is only in the
//! two answers that are for it, never in a list, a job, an error or the log.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use super::volumes::{Accepted, BAD_NAME, body, request_job, size};
use super::{
    ALL, bucket_path, has_no_buckets, missing, pool_path, records, valid_bucket_name,
    valid_volume_name,
};
use crate::agents::registry::Registry;
use crate::app::AppState;
use crate::auth::extract::{AuthUser, FreshAuthUser};
use crate::error::{ApiError, ErrorResponse};
use crate::incus::{self, IncusError, segment};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::projects::{InProject, ProjectQuery};

pub fn routes() -> Router<AppState> {
    let bucket = "/api/v1/hosts/{host}/pools/{pool}/buckets/{name}";
    Router::new()
        .route("/api/v1/hosts/{host}/buckets", post(create))
        .route(bucket, patch(update).delete(remove))
        .route(&format!("{bucket}/keys"), get(list_keys).post(create_key))
        .route(&format!("{bucket}/keys/{{key}}"), delete(remove_key))
        .route(&format!("{bucket}/keys/{{key}}/secret"), get(secret))
}

#[derive(Deserialize, ToSchema)]
pub struct CreateBucket {
    pool: String,
    /// 3 to 63 of `a-z`, digits, `.` and `-`, starting with a letter or digit. No
    /// other bucket of the host may have it.
    name: String,
    /// The size limit; 0 or none is no limit.
    #[schema(nullable = false)]
    size_mib: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateBucket {
    /// The new size limit; 0 is none.
    size_mib: u64,
}

/// What a key may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BucketRole {
    ReadOnly,
    /// Read and write.
    Admin,
}

#[derive(Serialize, ToSchema)]
pub struct BucketKey {
    pub name: String,
    pub role: BucketRole,
    pub access_key: String,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateBucketKey {
    /// 1 to 63 of letters, digits, `.`, `_` and `-`, with a letter or digit at
    /// both ends.
    name: String,
    role: BucketRole,
}

#[derive(Serialize, ToSchema)]
pub struct CreatedBucketKey {
    pub name: String,
    pub role: BucketRole,
    pub access_key: String,
    pub secret_key: String,
}

#[derive(Serialize, ToSchema)]
pub struct BucketSecret {
    pub secret_key: String,
}

/// Whether a new bucket `name` can be in `pool`: the pool can have buckets, and
/// no pool has one of this name. Incus finds a bucket by its name alone.
async fn check_new(reg: &Registry, host: &str, pool: &str, name: &str) -> Result<(), ApiError> {
    let pools = incus::get(reg, host, "/1.0/storage-pools?recursion=1").await?;
    let mut found = false;
    for (other, _) in records(&pools) {
        let path = format!("{}/buckets?{ALL}", pool_path(other));
        match incus::get(reg, host, &path).await {
            Ok(list) => {
                if records(&list).any(|(bucket, _)| bucket == name) {
                    return Err(ApiError::conflict(format!(
                        "the pool `{other}` already has a bucket with this name"
                    )));
                }
            }
            Err(e) if has_no_buckets(&e) && other == pool => {
                return Err(ApiError::bad_request("pool: it can't have buckets"));
            }
            Err(e) if has_no_buckets(&e) => {}
            Err(e) => return Err(missing("no such pool")(e)),
        }
        found |= other == pool;
    }
    if !found {
        return Err(ApiError::not_found("no such pool"));
    }
    Ok(())
}

/// `POST /api/v1/hosts/{host}/buckets` → `202 {job_id}`. Incus gives it a first
/// key, `admin`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/buckets",
    operation_id = "createBucket",
    summary = "Create a bucket",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    request_body = CreateBucket,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad body, or a pool that can't have buckets; the message names the field", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or pool", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or one of its pools has a bucket of this name (`conflict`, naming the pool)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    user: AuthUser,
    Path(host): Path<String>,
    request: Result<Json<CreateBucket>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let CreateBucket {
        pool,
        name,
        size_mib,
    } = body(request)?;
    if !valid_bucket_name(&name) {
        return Err(ApiError::bad_request(
            "name: 3 to 63 lowercase letters, digits, '.' or '-', starting with a letter or digit",
        ));
    }
    target::check_host(&state, &host).await?;
    check_new(&state.registry, &host, &pool, &name).await?;
    let config: Map<String, Value> = size(size_mib)
        .map(|size| ("size".to_owned(), size.into()))
        .into_iter()
        .collect();
    let new = json!({"name": name, "config": config});
    let job = NewJob::new("bucket.create", &host).target(&name);
    let registry = state.registry.clone();
    let turn = state.locks.host_wide(&host);
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, async move {
        let _turn = turn.lock().await;
        // Again, now that no other bucket can be made.
        check_new(&registry, &host, &pool, &name)
            .await
            .map_err(|e| e.message.into_owned())?;
        let path = format!("{}/buckets", pool_path(&pool));
        // The reply has the secret of the key that Incus made.
        incus::call(&registry, &host, "POST", &path, Some(new))
            .await
            .map(drop)
            .map_err(|e| e.to_string())
    }))
}

/// `PATCH /api/v1/hosts/{host}/pools/{pool}/buckets/{name}` → `202 {job_id}`.
#[utoipa::path(
    patch,
    path = "/api/v1/hosts/{host}/pools/{pool}/buckets/{name}",
    operation_id = "updateBucket",
    summary = "Resize a bucket",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("pool" = String, Path, description = "Pool name"),
        ("name" = String, Path, description = "Bucket name"),
        ProjectQuery,
    ),
    request_body = UpdateBucket,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad body", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or bucket", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, pool, name)): Path<(String, String, String)>,
    InProject(project): InProject,
    request: Result<Json<UpdateBucket>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = body(request)?;
    target::check_host(&state, &host).await?;
    let path = project.path(&bucket_path(&pool, &name));
    let bucket = incus::get(&state.registry, &host, &path)
        .await
        .map_err(missing("no such bucket"))?;
    // Incus would clear a description that the request leaves out.
    let new = json!({
        "description": bucket["description"],
        "config": {"size": size(Some(req.size_mib)).unwrap_or_default()},
    });
    let job = NewJob::new("bucket.resize", &host)
        .target(&name)
        .project(&project);
    Ok(request_job(
        &state,
        user,
        &host,
        job,
        "PATCH",
        path,
        Some(new),
    ))
}

/// `DELETE /api/v1/hosts/{host}/pools/{pool}/buckets/{name}` → `202 {job_id}`:
/// the bucket with all that is in it.
#[utoipa::path(
    delete,
    path = "/api/v1/hosts/{host}/pools/{pool}/buckets/{name}",
    operation_id = "deleteBucket",
    summary = "Delete a bucket and what is in it",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("pool" = String, Path, description = "Pool name"),
        ("name" = String, Path, description = "Bucket name"),
        ProjectQuery,
    ),
    responses(
        (status = 202, description = "Started; the job fails if there is no such bucket", body = ActionResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
    ),
)]
pub async fn remove(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, pool, name)): Path<(String, String, String)>,
    InProject(project): InProject,
) -> Result<Accepted, ApiError> {
    target::check_host(&state, &host).await?;
    let job = NewJob::new("bucket.delete", &host)
        .target(&name)
        .project(&project);
    let path = project.path(&bucket_path(&pool, &name));
    Ok(request_job(&state, user, &host, job, "DELETE", path, None))
}

/// The error of a request whose reply has secrets the hub doesn't know: Incus's
/// own text isn't passed on, as it could quote one.
fn unquoted(what: &'static str) -> impl FnOnce(IncusError) -> ApiError {
    move |mut e| {
        if e.http.is_some() {
            e.message = "Incus couldn't read the keys of this bucket".into();
        }
        missing(what)(e)
    }
}

fn role(record: &Value) -> BucketRole {
    match record["role"].as_str() {
        Some("admin") => BucketRole::Admin,
        _ => BucketRole::ReadOnly,
    }
}

/// `GET /api/v1/hosts/{host}/pools/{pool}/buckets/{name}/keys` → `[BucketKey]`.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/pools/{pool}/buckets/{name}/keys",
    operation_id = "listBucketKeys",
    summary = "The keys of a bucket",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("pool" = String, Path, description = "Pool name"),
        ("name" = String, Path, description = "Bucket name"),
        ProjectQuery,
    ),
    responses(
        (status = 200, description = "By name, without their secrets", body = Vec<BucketKey>),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "API keys may not use it (`key_forbidden`)", body = ErrorResponse),
        (status = 404, description = "No such host or bucket", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`)", body = ErrorResponse),
    ),
)]
pub async fn list_keys(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, pool, name)): Path<(String, String, String)>,
    InProject(project): InProject,
) -> Result<Json<Vec<BucketKey>>, ApiError> {
    target::check_host(&state, &host).await?;
    let path = project.path(&format!("{}/keys?recursion=1", bucket_path(&pool, &name)));
    let list = incus::get(&state.registry, &host, &path)
        .await
        .map_err(unquoted("no such bucket"))?;
    let mut keys: Vec<BucketKey> = records(&list)
        .map(|(name, record)| BucketKey {
            name: name.to_owned(),
            role: role(record),
            access_key: record["access-key"].as_str().unwrap_or_default().to_owned(),
        })
        .collect();
    keys.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Json(keys))
}

/// An access key and a secret key, as long as those Incus makes; the secret has
/// 160 random bits. In hex, as Incus refuses either if it starts with anything
/// but a letter or a digit, which base64 does now and then.
fn new_credentials() -> anyhow::Result<(String, String)> {
    let (mut access, mut secret) = ([0u8; 10], [0u8; 20]);
    for bytes in [&mut access[..], &mut secret[..]] {
        getrandom::fill(bytes).map_err(|e| anyhow::anyhow!("system randomness: {e}"))?;
    }
    Ok((hex::encode_upper(access), hex::encode(secret)))
}

/// An answer with a secret in it.
fn no_store(status: StatusCode, body: impl Serialize) -> Response {
    let no_store = [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))];
    (status, no_store, Json(body)).into_response()
}

/// `POST /api/v1/hosts/{host}/pools/{pool}/buckets/{name}/keys` →
/// `201 CreatedBucketKey` (`Cache-Control: no-store`).
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/pools/{pool}/buckets/{name}/keys",
    operation_id = "createBucketKey",
    summary = "Create a key of a bucket",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("pool" = String, Path, description = "Pool name"),
        ("name" = String, Path, description = "Bucket name"),
        ProjectQuery,
    ),
    request_body = CreateBucketKey,
    responses(
        (status = 201, description = "The key with its secret", body = CreatedBucketKey),
        (status = 400, description = "Bad body", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "No fresh code (`reauth_required`), an API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or bucket", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or the bucket has a key of this name (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn create_key(
    State(state): State<AppState>,
    _user: FreshAuthUser,
    Path((host, pool, name)): Path<(String, String, String)>,
    InProject(project): InProject,
    request: Result<Json<CreateBucketKey>, JsonRejection>,
) -> Result<Response, ApiError> {
    let req = body(request)?;
    if !valid_volume_name(&req.name) {
        return Err(ApiError::bad_request(BAD_NAME));
    }
    target::check_host(&state, &host).await?;
    // Made here, not by Incus: only a secret that is known can be kept out of
    // Incus's error, which may quote the request.
    let (access_key, secret_key) = new_credentials()?;
    let new = json!({
        "name": req.name, "role": req.role,
        "access-key": access_key, "secret-key": secret_key,
    });
    let path = project.path(&format!("{}/keys", bucket_path(&pool, &name)));
    incus::call(&state.registry, &host, "POST", &path, Some(new))
        .await
        .map_err(|mut e| {
            if e.http == Some(409) {
                return ApiError::conflict("the bucket already has a key with this name");
            }
            e.message = e.message.replace(&secret_key, "***");
            missing("no such bucket")(e)
        })?;
    let key = CreatedBucketKey {
        name: req.name,
        role: req.role,
        access_key,
        secret_key,
    };
    Ok(no_store(StatusCode::CREATED, key))
}

fn key_path(pool: &str, bucket: &str, key: &str) -> String {
    format!("{}/keys/{}", bucket_path(pool, bucket), segment(key))
}

/// `GET /api/v1/hosts/{host}/pools/{pool}/buckets/{name}/keys/{key}/secret` →
/// `BucketSecret` (`Cache-Control: no-store`).
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/pools/{pool}/buckets/{name}/keys/{key}/secret",
    operation_id = "getBucketSecret",
    summary = "The secret of a bucket's key",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("pool" = String, Path, description = "Pool name"),
        ("name" = String, Path, description = "Bucket name"),
        ("key" = String, Path, description = "Key name"),
        ProjectQuery,
    ),
    responses(
        (status = 200, description = "The secret key", body = BucketSecret),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "No fresh code (`reauth_required`), or an API key (`key_forbidden`)", body = ErrorResponse),
        (status = 404, description = "No such host, bucket or key", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`)", body = ErrorResponse),
    ),
)]
pub async fn secret(
    State(state): State<AppState>,
    _user: FreshAuthUser,
    Path((host, pool, name, key)): Path<(String, String, String, String)>,
    InProject(project): InProject,
) -> Result<Response, ApiError> {
    target::check_host(&state, &host).await?;
    let record = incus::get(
        &state.registry,
        &host,
        &project.path(&key_path(&pool, &name, &key)),
    )
    .await
    .map_err(unquoted("no such key"))?;
    let secret_key = record["secret-key"].as_str().unwrap_or_default().to_owned();
    Ok(no_store(StatusCode::OK, BucketSecret { secret_key }))
}

/// `DELETE /api/v1/hosts/{host}/pools/{pool}/buckets/{name}/keys/{key}` → `204`.
#[utoipa::path(
    delete,
    path = "/api/v1/hosts/{host}/pools/{pool}/buckets/{name}/keys/{key}",
    operation_id = "deleteBucketKey",
    summary = "Delete a key of a bucket",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("pool" = String, Path, description = "Pool name"),
        ("name" = String, Path, description = "Bucket name"),
        ("key" = String, Path, description = "Key name"),
        ProjectQuery,
    ),
    responses(
        (status = 204, description = "Gone; clients with it are refused from now on"),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, bucket or key", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn remove_key(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, pool, name, key)): Path<(String, String, String, String)>,
    InProject(project): InProject,
) -> Result<StatusCode, ApiError> {
    target::check_host(&state, &host).await?;
    let path = project.path(&key_path(&pool, &name, &key));
    incus::call(&state.registry, &host, "DELETE", &path, None)
        .await
        .map_err(missing("no such key"))?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Incus's `^[A-Za-z0-9][A-Za-z0-9+/=._-]*$` (`ValidateBucketKey`).
    fn incus_takes(value: &str) -> bool {
        value.starts_with(|c: char| c.is_ascii_alphanumeric())
            && value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+/=._-".contains(c))
    }

    /// Many, as one that is refused only now and then has to show every time.
    #[test]
    fn incus_takes_every_key() {
        for _ in 0..5000 {
            let (access, secret) = new_credentials().unwrap();
            assert!(incus_takes(&access), "access key {access}");
            assert!(incus_takes(&secret), "secret key {secret}");
            assert_eq!((access.len(), secret.len()), (20, 40));
        }
    }
}
