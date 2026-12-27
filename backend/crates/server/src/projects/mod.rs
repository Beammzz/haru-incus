//! Incus projects: which one a request is about.

pub mod api;
pub mod limits;
pub mod moving;

use axum::Router;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde_json::Value;
use url::form_urlencoded;
use utoipa::IntoParams;

use crate::app::AppState;
use crate::error::ApiError;
use crate::incus::segment;

pub const DEFAULT: &str = "default";

pub fn routes() -> Router<AppState> {
    api::routes()
        .merge(limits::routes())
        .merge(moving::routes())
}

/// The Incus path of a project.
pub(crate) fn project_path(name: &str) -> String {
    format!("/1.0/projects/{}", segment(name))
}

/// The query field that names a project, here and in Incus.
const FIELD: &str = "project";

/// What a query value may have as it is.
const VALUE: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_');

/// A project of a host. Its name went through [`Project::named`], or is Incus's
/// own.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Project(String);

impl Default for Project {
    fn default() -> Self {
        Self(DEFAULT.to_owned())
    }
}

impl Project {
    /// `None` if no project can have that name.
    pub fn named(name: &str) -> Option<Self> {
        let ok =
            (1..=63).contains(&name.len()) && !name.chars().any(|c| c == '/' || c.is_control());
        ok.then(|| Self(name.to_owned()))
    }

    /// The project of a record or an event of Incus's.
    pub fn of(record: &Value) -> Self {
        let name = record[FIELD].as_str().filter(|name| !name.is_empty());
        name.map_or_else(Self::default, |name| Self(name.to_owned()))
    }

    /// The project that a URL of Incus's is in.
    pub fn of_url(url: &str) -> Self {
        let query = url.split_once('?').map_or("", |(_, query)| query);
        let name = asked(query).next().filter(|name| !name.is_empty());
        name.map_or_else(Self::default, Self)
    }

    pub fn is_default(&self) -> bool {
        self.0 == DEFAULT
    }

    pub fn name(&self) -> &str {
        &self.0
    }

    /// `path` of Incus's API in this project. That of `default` stays as it is.
    pub fn path(&self, path: &str) -> String {
        if self.is_default() {
            return path.to_owned();
        }
        let mark = if path.contains('?') { '&' } else { '?' };
        let name = utf8_percent_encode(&self.0, VALUE);
        format!("{path}{mark}{FIELD}={name}")
    }

    /// What tells the instance from one of the same name in another project.
    /// `<key>-old` is the key of its kept version.
    pub fn key(&self, instance: &str) -> String {
        if self.is_default() {
            return instance.to_owned();
        }
        format!("{}/{instance}", self.0)
    }

    /// What an app is told where a missing project means `default`.
    pub fn told(&self) -> Option<String> {
        (!self.is_default()).then(|| self.0.clone())
    }
}

/// Every `project` in a query.
fn asked(query: &str) -> impl Iterator<Item = String> + '_ {
    form_urlencoded::parse(query.as_bytes())
        .filter(|(field, _)| field == FIELD)
        .map(|(_, name)| name.into_owned())
}

/// Whether a request names a project other than `default`.
pub(crate) fn leaves_default(parts: &Parts) -> bool {
    asked(parts.uri.query().unwrap_or_default()).any(|name| name != DEFAULT)
}

/// `?project=`, as the OpenAPI file has it. Handlers take [`InProject`].
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // only describes the field
pub struct ProjectQuery {
    /// The Incus project; `default` if it isn't given.
    project: Option<String>,
}

/// `?all_projects=`, for what lists things by name.
#[derive(Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AllProjects {
    /// Also what is in other projects than `default`. Only for a client that
    /// names the `project` when it acts on one: without that it is `default`'s.
    all_projects: Option<bool>,
}

impl AllProjects {
    pub fn shows(&self, project: &str) -> bool {
        project == DEFAULT || self.all_projects == Some(true)
    }
}

/// The project that `?project=` names.
pub struct InProject(pub Project);

impl FromRequestParts<AppState> for InProject {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &AppState) -> Result<Self, ApiError> {
        let mut names = asked(parts.uri.query().unwrap_or_default());
        let Some(name) = names.next() else {
            return Ok(Self(Project::default()));
        };
        let project = Project::named(&name).filter(|_| names.next().is_none());
        project
            .map(Self)
            .ok_or_else(|| ApiError::bad_request("project: not the name of a project"))
    }
}
