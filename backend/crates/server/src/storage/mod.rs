//! `/api/v1/hosts/{host}/storage`: the custom volumes, ISOs, S3 buckets and
//! pools of a host, read live.

pub(crate) mod buckets;
pub(crate) mod isos;
pub(crate) mod s3;
pub(crate) mod volumes;

use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use percent_encoding::percent_decode_str;
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

pub use s3::{S3Mode, S3Status};

use crate::agents::registry::Registry;
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::incus::{self, IncusError, segment};
use crate::instances::target;
use crate::projects::{AllProjects, DEFAULT, Project};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/hosts/{host}/storage", get(show))
        .merge(volumes::routes())
        .merge(isos::routes())
        .merge(buckets::routes())
        .merge(s3::routes())
}

/// The error of a storage read: Incus's 404 is about `what`, not the instance
/// that the general text names.
pub(crate) fn missing(what: &'static str) -> impl FnOnce(IncusError) -> ApiError {
    move |e| match e.http {
        Some(404) => ApiError::not_found(what),
        _ => e.into(),
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct HostStorage {
    /// By name.
    pub pools: Vec<Pool>,
    /// Custom volumes and ISOs, by pool then name.
    pub volumes: Vec<Volume>,
    /// By pool then name.
    pub buckets: Vec<Bucket>,
    pub s3: S3Status,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Pool {
    pub name: String,
    pub driver: String,
    /// Bytes; null when Incus can't say.
    #[schema(required = true)]
    pub used: Option<u64>,
    /// Bytes; null when Incus can't say.
    #[schema(required = true)]
    pub total: Option<u64>,
    /// Whether it can hold buckets.
    pub buckets: bool,
}

/// What a custom volume holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum StoredKind {
    Filesystem,
    Block,
    Iso,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Volume {
    pub pool: String,
    pub name: String,
    pub kind: StoredKind,
    /// The size limit in bytes; null when there is none.
    #[schema(required = true)]
    pub size: Option<u64>,
    /// The Incus project it is in. `default` has those of every project that
    /// isn't separate.
    #[schema(required = false)]
    pub project: String,
    /// The names of the instances that have it, of any project.
    pub instances: Vec<String>,
    /// The instances that have it.
    #[schema(required = false)]
    pub users: Vec<InstanceUser>,
    /// The profiles that have it.
    pub profiles: Vec<String>,
}

/// An instance that uses something.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, ToSchema)]
pub struct InstanceUser {
    pub project: String,
    pub name: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Bucket {
    pub pool: String,
    pub name: String,
    /// The Incus project it is in.
    #[schema(required = false)]
    pub project: String,
    /// The size limit in bytes; null when there is none.
    #[schema(required = true)]
    pub size: Option<u64>,
    /// How many keys it has.
    pub keys: u32,
    /// Where S3 clients find it; null while S3 is off or broken.
    #[schema(required = true)]
    pub url: Option<String>,
}

/// A name for a new volume: 1 to 63 of letters, digits, `.`, `_` and `-`,
/// with a letter or digit at both ends.
pub fn valid_volume_name(name: &str) -> bool {
    let end = |c: char| c.is_ascii_alphanumeric();
    (1..=63).contains(&name.len())
        && name.starts_with(end)
        && name.ends_with(end)
        && name.chars().all(|c| end(c) || matches!(c, '.' | '_' | '-'))
}

/// A name for a new bucket: 3 to 63 of `a-z`, digits, `.` and `-`, starting
/// with a letter or digit.
pub fn valid_bucket_name(name: &str) -> bool {
    let start = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    (3..=63).contains(&name.len())
        && name.starts_with(start)
        && name.chars().all(|c| start(c) || matches!(c, '.' | '-'))
}

/// A list with its records, of every project.
const ALL: &str = "recursion=1&all-projects=true";

pub(crate) fn pool_path(pool: &str) -> String {
    format!("/1.0/storage-pools/{}", segment(pool))
}

/// The Incus path of a custom volume.
pub fn volume_path(pool: &str, name: &str) -> String {
    format!("{}/volumes/custom/{}", pool_path(pool), segment(name))
}

fn bucket_path(pool: &str, name: &str) -> String {
    format!("{}/buckets/{}", pool_path(pool), segment(name))
}

/// The instances and the profiles among `used_by` URLs, which also name
/// snapshots and networks. Each once, sorted.
pub fn users(used_by: &Value) -> (Vec<String>, Vec<String>) {
    let of = |prefix: &str| {
        let mut names: Vec<String> = used_by
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|url| {
                let path = url.as_str()?.split('?').next()?;
                let name = path.strip_prefix(prefix)?;
                (!name.contains('/'))
                    .then(|| percent_decode_str(name).decode_utf8_lossy().into_owned())
            })
            .collect();
        names.sort();
        names.dedup();
        names
    };
    (of("/1.0/instances/"), of("/1.0/profiles/"))
}

/// The instances among `used_by` URLs, `default`'s first. Each once.
pub(crate) fn instance_users(used_by: &Value) -> Vec<InstanceUser> {
    let urls = used_by.as_array().into_iter().flatten();
    let mut users: Vec<InstanceUser> = urls
        .filter_map(|url| {
            let (names, _) = users(&Value::Array(vec![url.clone()]));
            Some(InstanceUser {
                project: Project::of_url(url.as_str()?).name().to_owned(),
                name: names.into_iter().next()?,
            })
        })
        .collect();
    users.sort_by(|a, b| {
        let key = |user: &InstanceUser| (user.project != DEFAULT, user.clone());
        key(a).cmp(&key(b))
    });
    users.dedup();
    users
}

/// The bytes of an Incus size such as `10GiB`, `5GB` or `1000`.
pub(crate) fn bytes(size: &Value) -> Option<u64> {
    let size = size.as_str()?;
    let digits = size.find(|c: char| !c.is_ascii_digit());
    let (number, unit) = size.split_at(digits.unwrap_or(size.len()));
    let (base, power) = match unit {
        "" | "B" => (1, 0),
        "kB" => (1000, 1),
        "MB" => (1000, 2),
        "GB" => (1000, 3),
        "TB" => (1000, 4),
        "PB" => (1000, 5),
        "EB" => (1000, 6),
        "KiB" => (1024, 1),
        "MiB" => (1024, 2),
        "GiB" => (1024, 3),
        "TiB" => (1024, 4),
        "PiB" => (1024, 5),
        "EiB" => (1024, 6),
        _ => return None,
    };
    number
        .parse::<u64>()
        .ok()?
        .checked_mul(u64::pow(base, power))
}

/// The records of a list reply.
pub(crate) fn records(list: &Value) -> impl Iterator<Item = (&str, &Value)> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|record| Some((record["name"].as_str()?, record)))
}

/// A custom volume; `None` for a snapshot, which is listed as
/// `<volume>/<snapshot>`.
fn volume(pool: &str, name: &str, record: &Value) -> Option<Volume> {
    let kind = match record["content_type"].as_str()? {
        "filesystem" => StoredKind::Filesystem,
        "block" => StoredKind::Block,
        "iso" => StoredKind::Iso,
        _ => return None,
    };
    if name.contains('/') {
        return None;
    }
    let (instances, profiles) = users(&record["used_by"]);
    Some(Volume {
        pool: pool.to_owned(),
        name: name.to_owned(),
        kind,
        size: bytes(&record["config"]["size"]),
        project: Project::of(record).name().to_owned(),
        users: instance_users(&record["used_by"]),
        instances,
        profiles,
    })
}

/// What Incus answers for the buckets of a pool whose driver has none.
fn has_no_buckets(e: &IncusError) -> bool {
    e.http == Some(400) && e.message.contains("does not support buckets")
}

/// How many keys the bucket has. The list without `recursion` is only URLs, so
/// no secret comes to the hub.
async fn keys(
    reg: &Registry,
    host: &str,
    project: &Project,
    pool: &str,
    name: &str,
) -> Result<u32, IncusError> {
    let path = project.path(&format!("{}/keys", bucket_path(pool, name)));
    let keys = incus::get(reg, host, &path).await?;
    Ok(keys.as_array().map_or(0, |keys| keys.len() as u32))
}

/// `GET /api/v1/hosts/{host}/storage` → `HostStorage`.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/storage",
    operation_id = "getStorage",
    summary = "Pools, volumes, ISOs, buckets and S3 of a host",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id"), AllProjects),
    responses(
        (status = 200, description = "What the host stores", body = HostStorage),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "API keys may not use it (`key_forbidden`)", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn show(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(host): Path<String>,
    Query(all): Query<AllProjects>,
) -> Result<Json<HostStorage>, ApiError> {
    target::check_host(&state, &host).await?;
    let reg = &state.registry;
    let (server, pool_list, networks) = tokio::try_join!(
        incus::get(reg, &host, "/1.0"),
        incus::get(reg, &host, "/1.0/storage-pools?recursion=1"),
        incus::get(reg, &host, "/1.0/networks?recursion=1"),
    )?;
    let (s3, base) = s3::status(&server, &networks);
    let mut pool_list: Vec<_> = records(&pool_list).collect();
    pool_list.sort_by_key(|(name, _)| *name);
    let (mut pools, mut volumes, mut buckets) = (Vec::new(), Vec::new(), Vec::new());
    // One pool after the other, not to flood the agent.
    for (pool, record) in pool_list {
        let resources = format!("{}/resources", pool_path(pool));
        let custom = format!("{}/volumes/custom?{ALL}", pool_path(pool));
        let bucket_list = format!("{}/buckets?{ALL}", pool_path(pool));
        let (resources, custom, bucket_list) = tokio::join!(
            incus::get(reg, &host, &resources),
            incus::get(reg, &host, &custom),
            incus::get(reg, &host, &bucket_list),
        );
        let space = resources.map(|r| r["space"].clone()).unwrap_or_default();
        let bucket_list = match bucket_list {
            Ok(list) => Some(list),
            Err(e) if has_no_buckets(&e) => None,
            Err(e) => return Err(missing("no such pool")(e)),
        };
        pools.push(Pool {
            name: pool.to_owned(),
            driver: record["driver"].as_str().unwrap_or_default().to_owned(),
            used: space["used"].as_u64(),
            total: space["total"].as_u64(),
            buckets: bucket_list.is_some(),
        });
        let custom = custom.map_err(missing("no such pool"))?;
        let found = records(&custom).filter_map(|(name, r)| volume(pool, name, r));
        volumes.extend(found.filter(|volume| all.shows(&volume.project)));
        for (name, record) in records(&bucket_list.unwrap_or_default()) {
            let project = Project::of(record);
            if !all.shows(project.name()) {
                continue;
            }
            buckets.push(Bucket {
                pool: pool.to_owned(),
                name: name.to_owned(),
                project: project.name().to_owned(),
                size: bytes(&record["config"]["size"]),
                keys: keys(reg, &host, &project, pool, name)
                    .await
                    .map_err(missing("no such bucket"))?,
                url: base
                    .as_ref()
                    .map(|base| format!("{base}/{}", segment(name))),
            });
        }
    }
    volumes.sort_by(|a, b| {
        let key = |v: &Volume| (v.pool.clone(), v.name.clone(), v.project != DEFAULT);
        (key(a), &a.project).cmp(&(key(b), &b.project))
    });
    buckets.sort_by(|a, b| (&a.pool, &a.name).cmp(&(&b.pool, &b.name)));
    Ok(Json(HostStorage {
        pools,
        volumes,
        buckets,
        s3,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn new_names() {
        let long = "a".repeat(63);
        for name in ["a", "Web-data_1.0", long.as_str()] {
            assert!(valid_volume_name(name), "{name}");
        }
        let longer = "a".repeat(64);
        for name in ["", "-a", "a-", "a b", "a/b", "..", "é", longer.as_str()] {
            assert!(!valid_volume_name(name), "{name}");
        }
        for name in ["abc", "1.photos-", long.as_str()] {
            assert!(valid_bucket_name(name), "{name}");
        }
        for name in ["ab", "Abc", "-abc", ".abc", "a_bc", longer.as_str()] {
            assert!(!valid_bucket_name(name), "{name}");
        }
    }

    #[test]
    fn names_are_encoded_into_paths() {
        assert_eq!(
            volume_path("my pool", "a?b#c%d-e.f_g"),
            "/1.0/storage-pools/my%20pool/volumes/custom/a%3Fb%23c%25d-e.f_g"
        );
    }

    #[test]
    fn sizes() {
        for (size, want) in [
            ("1000", Some(1000)),
            ("5B", Some(5)),
            ("2kB", Some(2000)),
            ("3MiB", Some(3 << 20)),
            ("1TB", Some(1_000_000_000_000)),
            ("", None),
            ("GiB", None),
            ("1.5GiB", None),
            ("99999999999EiB", None),
        ] {
            assert_eq!(bytes(&json!(size)), want, "{size}");
        }
    }
}
