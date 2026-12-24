//! Whether the distro of an image has a package: `GET /api/v1/packages`. It
//! only informs, so whatever goes wrong is `unknown`, never `missing`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use url::Url;
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::guard::app_query;
use crate::error::{ApiError, ErrorResponse};
use crate::fetch::Fetch;
use crate::keys::extract::{Allow, ReadInstances};
use alpine::Alpine;
use apt::{Apt, Distro};

mod alpine;
mod apt;

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_NAMES: usize = 50;

/// The distros' servers.
pub struct Sources {
    pub debian: Url,
    pub ubuntu: Url,
    pub alpine: Url,
}

impl Default for Sources {
    fn default() -> Self {
        let url = |url: &str| url.parse().expect("a valid URL");
        Self {
            debian: url("https://api.ftp-master.debian.org"),
            ubuntu: url("https://people.canonical.com"),
            alpine: url("https://dl-cdn.alpinelinux.org"),
        }
    }
}

/// What is known about names: the version, or `None` for a package that isn't
/// there. A name that is left out couldn't be checked.
type Answers = HashMap<String, Option<String>>;

pub struct Packages {
    apt: Apt,
    alpine: Alpine,
}

impl Packages {
    pub fn new(sources: Sources) -> Self {
        let fetch = Arc::new(Fetch::default());
        Self {
            apt: Apt::new(sources.debian, sources.ubuntu, fetch.clone()),
            alpine: Alpine::new(sources.alpine, fetch),
        }
    }

    async fn check(&self, os: &str, release: &str, arch: &str, names: &[&str]) -> Answers {
        // What an agent reports, as Debian and as Alpine call it.
        let (deb, apk) = match arch {
            "x86_64" => ("amd64", "x86_64"),
            "aarch64" => ("arm64", "aarch64"),
            "armv7l" | "arm" => ("armhf", "armv7"),
            _ => return Answers::new(),
        };
        match os {
            "Debian" => self.apt.check(Distro::Debian, release, deb, names).await,
            "Ubuntu" => self.apt.check(Distro::Ubuntu, release, deb, names).await,
            "Alpine" => self.alpine.check(release, apk, names).await,
            _ => Answers::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PackageState {
    Found,
    Missing,
    /// It couldn't be checked.
    Unknown,
}

#[derive(Serialize, ToSchema)]
pub struct PackageCheck {
    pub name: String,
    pub state: PackageState,
    /// Only with `found`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub version: Option<String>,
}

struct Asked {
    os: String,
    release: String,
    arch: String,
    names: Vec<String>,
}

/// The parameters, checked: the release and the names go into a URL.
fn asked(query: Vec<(String, String)>) -> Result<Asked, ApiError> {
    let (mut os, mut release, mut arch, mut names) = (None, None, None, Vec::new());
    for (key, value) in query {
        match key.as_str() {
            "os" => os = Some(value),
            "release" => release = Some(value),
            "arch" => arch = Some(value),
            "name" => names.push(value),
            _ => {}
        }
    }
    let (Some(os), Some(release), Some(arch)) = (os, release, arch) else {
        return Err(ApiError::BAD_QUERY);
    };
    let release_ok = (1..=40).contains(&release.len())
        && release
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b));
    if !release_ok {
        return Err(ApiError::bad_request("bad release"));
    }
    if !(1..=MAX_NAMES).contains(&names.len()) {
        return Err(ApiError::bad_request("expected 1 to 50 package names"));
    }
    if !names.iter().all(|name| is_package_name(name)) {
        return Err(ApiError::bad_request("bad package name"));
    }
    Ok(Asked {
        os,
        release,
        arch,
        names,
    })
}

fn is_package_name(name: &str) -> bool {
    name.len() <= 100
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+._-".contains(&b))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/packages", get(list))
}

/// `GET /api/v1/packages?os=&release=&arch=&name=&name=` → `[PackageCheck]`.
#[utoipa::path(
    get,
    path = "/api/v1/packages",
    operation_id = "checkPackages",
    summary = "Whether a distro has these packages",
    tag = "packages",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("os" = String, Query, description = "As in `LinuxImage`; Debian, Ubuntu and Alpine can be checked"),
        ("release" = String, Query, description = "As in `LinuxImage`"),
        ("arch" = String, Query, description = "As in `HostSummary`"),
        ("name" = Vec<String>, Query, description = "1 to 50 package names, repeated"),
    ),
    responses(
        (status = 200, description = "One per name, in the order asked; `unknown` where it couldn't be checked", body = Vec<PackageCheck>),
        (status = 400, description = "A parameter is missing, or a release or name isn't one", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
    ),
)]
async fn list(
    State(state): State<AppState>,
    _caller: Allow<ReadInstances>,
    query: Result<Query<Vec<(String, String)>>, QueryRejection>,
) -> Result<Json<Vec<PackageCheck>>, ApiError> {
    let asked = asked(app_query(query)?)?;
    let mut names: Vec<&str> = Vec::new();
    for name in &asked.names {
        if !names.contains(&name.as_str()) {
            names.push(name);
        }
    }
    let answers = state
        .packages
        .check(&asked.os, &asked.release, &asked.arch, &names)
        .await;
    let checks = asked.names.iter().map(|name| {
        let (state, version) = match answers.get(name) {
            Some(Some(version)) => (PackageState::Found, Some(version.clone())),
            Some(None) => (PackageState::Missing, None),
            None => (PackageState::Unknown, None),
        };
        PackageCheck {
            name: name.clone(),
            state,
            version,
        }
    });
    Ok(Json(checks.collect()))
}
