//! Editing a profile, as an instance is edited. A change reaches every instance
//! that has it, so what each of them gets before and after it counts.

use std::iter;

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use serde_json::{Map, Value, json};

use crate::agents::registry::Registry;
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::auth::session::unix;
use crate::error::{ApiError, ErrorResponse};
use crate::images::create::host_openings;
use crate::incus;
use crate::instances::edit::api::{
    CHANGED, DeviceUpdate, SettingsUpdate, Version, YamlDocument, merged, takes_a_host_card,
    unquoted, version,
};
use crate::instances::edit::devices::{DeviceSpec, adds_folder, remove_device, set_device};
use crate::instances::edit::draft::Draft;
use crate::instances::edit::settings::apply_profile_settings;
use crate::instances::edit::yaml::{PROFILE, check_lines, from_yaml, to_yaml};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::oci::steps::{Target, is_lost};
use crate::profiles::{ALL, checked_path};
use crate::projects::{DEFAULT, InProject, Project, ProjectQuery};
use crate::storage::{InstanceUser, instance_users, missing};

type Accepted = (StatusCode, Json<ActionResponse>);

const INSTANCES: &str = "/1.0/instances?recursion=1&all-projects=true";

/// What the profile, or an instance that has it, gets before and after a
/// change: config and devices.
struct Reach {
    /// Where its networks are.
    project: Project,
    before: (Value, Value),
    after: (Value, Value),
}

impl Reach {
    fn opens_more(&self) -> bool {
        let openings = |(config, devices): &(Value, Value)| host_openings(config, devices);
        !openings(&self.after).is_subset(&openings(&self.before))
    }
}

/// Why nothing is saved when what `user` gets from the profile can't be read.
fn unreadable(user: &InstanceUser) -> ApiError {
    let there = match user.project.as_str() {
        DEFAULT => String::new(),
        project => format!(" in project {project}"),
    };
    ApiError::conflict(format!(
        "{}{there} has the profile, but Incus doesn't show what it gets from it, so the \
         change can't be checked",
        user.name
    ))
}

/// The instances that have the profile `was`, before and after it is `now`.
/// Taking something from a profile can bring what another one gives.
async fn users_reach(
    registry: &Registry,
    host: &str,
    was: &Value,
    now: &Value,
) -> Result<Vec<Reach>, ApiError> {
    let users = instance_users(&was["used_by"]);
    if users.is_empty() {
        return Ok(Vec::new());
    }
    let instances = incus::get(registry, host, INSTANCES).await?;
    let profiles = incus::get(registry, host, ALL).await?;
    // All profiles of an instance that has this one are in its project.
    let project = Project::of(was);
    let given = |name: &str| {
        if was["name"] == name {
            return Some(now);
        }
        let mut all = profiles.as_array().into_iter().flatten();
        all.find(|other| other["name"] == name && Project::of(other) == project)
    };
    users
        .iter()
        .map(|user| {
            let mut all = instances.as_array().into_iter().flatten();
            let record = all.find(|record| {
                record["name"] == user.name.as_str() && Project::of(record).name() == user.project
            });
            // Incus lists one that it can't load without its profiles and
            // config: what it would get can't be told.
            let read = record.and_then(|record| {
                let names = record["profiles"].as_array()?;
                names.contains(&was["name"]).then_some((record, names))
            });
            let Some((record, names)) = read else {
                return Err(unreadable(user));
            };
            let layers = names
                .iter()
                .map(|name| name.as_str().and_then(given))
                .collect::<Option<Vec<_>>>()
                // Gone since the instance was read.
                .ok_or_else(|| ApiError::conflict(CHANGED))?;
            let own = Draft::from_record(record);
            Ok(Reach {
                project: Project::of(record),
                before: (
                    record["expanded_config"].clone(),
                    record["expanded_devices"].clone(),
                ),
                after: merged(layers, &own.config, &own.devices),
            })
        })
        .collect()
}

/// [`save`](crate::instances::edit::api::save) for a profile. The host's turn
/// is held from the first read to the end of the job, as what a change reaches
/// depends on the other profiles.
async fn save(
    state: &AppState,
    user: AuthUser,
    host: &str,
    project: &Project,
    name: &str,
    expected: &str,
    change: impl FnOnce(&mut Draft) -> Result<(), ApiError>,
) -> Result<Accepted, ApiError> {
    let path = checked_path(state, host, project, name).await?;
    let turn = state.locks.host_turn(host, state.turn_wait).await?;
    let registry = &state.registry;
    let read = incus::get_tagged(registry, host, &path)
        .await
        .map_err(missing("no such profile"))?;
    let record = read.value;
    if expected != version(&record) {
        return Err(ApiError::conflict(CHANGED));
    }
    let mut draft = Draft::from_record(&record);
    change(&mut draft)?;

    let now = json!({"config": draft.config, "devices": draft.devices});
    let mut reaches = users_reach(registry, host, &record, &now).await?;
    // And the profile itself, for who gets it later.
    reaches.push(Reach {
        project: Project::of(&record),
        before: (record["config"].clone(), record["devices"].clone()),
        after: merged(iter::empty(), &draft.config, &draft.devices),
    });
    let cards = reaches
        .iter()
        .map(|reach| (&reach.project, &reach.before.1, &reach.after.1));
    let opens_more =
        reaches.iter().any(Reach::opens_more) || takes_a_host_card(registry, host, cards).await?;
    let caller = Caller::Person(user);
    if opens_more {
        caller.host_access(host, unix(state.clock.now()))?;
    }

    // Incus quotes values in some errors, those of the instances too.
    let mut target = Target::new(state.clone(), host.to_owned(), project.clone());
    for reach in &reaches {
        for config in [&reach.before.0, &reach.after.0] {
            if let Some(config) = config.as_object() {
                target.hide_secrets(config);
            }
        }
    }
    let new = NewJob::new("profile.update", host)
        .target(name)
        .project(&Project::of(&record));
    let put = draft.into_profile_put(&record);
    let job = async move {
        let _turn = turn;
        incus::put_tagged(&target.state.registry, &target.host, &path, put, &read.etag)
            .await
            .map_err(|e| match e.http {
                Some(412) => CHANGED.into(),
                // Incus saves the profile before it updates the instances.
                _ if is_lost(&e) => format!(
                    "{} (the profile may still have been saved)",
                    target.hide_in(&e.message)
                ),
                // Also when only some instances couldn't take it: its text
                // names them and says that the profile is saved.
                _ => target.hide_in(&e.message),
            })
    };
    Ok(target::spawn_host_job(state, &caller, new, job))
}

/// `PATCH .../profiles/{profile}/settings` → `202 {job_id}`.
#[utoipa::path(
    patch,
    path = "/api/v1/hosts/{host}/profiles/{profile}/settings",
    operation_id = "updateProfileSettings",
    summary = "Change a profile's description and settings",
    tag = "profiles",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("profile" = String, Path, description = "Profile name"),
        ProjectQuery,
    ),
    request_body = SettingsUpdate,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name or body, or `profiles`, which a profile has none of. `limits.cpu` and `limits.memory` can be set too. The message names a refused field or key; for a body of the wrong shape it says only that", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), a change that gives the profile or an instance that has it more access to the host without a fresh TOTP (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, profile or network", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), or `conflict`: it was changed meanwhile, Incus doesn't show what an instance that has it gets from it, or something else is being changed on this host", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn update_profile_settings(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    request: Result<Json<SettingsUpdate>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = unquoted(request)?;
    let change = |draft: &mut Draft| {
        apply_profile_settings(draft, &req.settings).map_err(ApiError::bad_request)
    };
    save(&state, user, &host, &project, &name, &req.version, change).await
}

/// `PUT .../profiles/{profile}/devices/{device}` → `202 {job_id}`: the
/// profile's device of that name is what the body says.
#[utoipa::path(
    put,
    path = "/api/v1/hosts/{host}/profiles/{profile}/devices/{device}",
    operation_id = "setProfileDevice",
    summary = "Add or change a device of a profile",
    tag = "profiles",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("profile" = String, Path, description = "Profile name"),
        ("device" = String, Path, description = "Device name"),
        ProjectQuery,
    ),
    request_body = DeviceUpdate,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name or body, or `root_disk`, which is changed in the YAML. The message names a refused field; for a body of the wrong shape it says only that", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), a change that gives the profile or an instance that has it more access to the host without a fresh TOTP (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, profile or network", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), or `conflict`: it was changed meanwhile, Incus doesn't show what an instance that has it gets from it, or something else is being changed on this host", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn set_profile_device(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name, device)): Path<(String, String, String)>,
    InProject(project): InProject,
    request: Result<Json<DeviceUpdate>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = unquoted(request)?;
    let change = |draft: &mut Draft| {
        if matches!(req.device, DeviceSpec::RootDisk { .. }) {
            let why = "device: the root disk of a profile is changed in its YAML";
            return Err(ApiError::bad_request(why));
        }
        // A profile inherits nothing.
        let none = Map::new();
        let new_folder = adds_folder(draft, &device, &req.device, &none);
        set_device(draft, &device, &req.device, &none).map_err(ApiError::bad_request)?;
        // As in a container, where the files then keep their owners: a
        // profile can serve one, and a VM takes no notice.
        if new_folder && let Some(folder) = draft.devices.get_mut(&device) {
            folder.insert("shift".into(), "true".into());
        }
        Ok(())
    };
    save(&state, user, &host, &project, &name, &req.version, change).await
}

/// `DELETE .../profiles/{profile}/devices/{device}?version=` → `202 {job_id}`.
#[utoipa::path(
    delete,
    path = "/api/v1/hosts/{host}/profiles/{profile}/devices/{device}",
    operation_id = "removeProfileDevice",
    summary = "Remove a device of a profile",
    tag = "profiles",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("profile" = String, Path, description = "Profile name"),
        ("device" = String, Path, description = "Device name"),
        Version,
        ProjectQuery,
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name or query, or not a device of the profile", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), a removal that gives an instance that has the profile more access to the host without a fresh TOTP (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, profile or network", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), or `conflict`: it was changed meanwhile, Incus doesn't show what an instance that has it gets from it, or something else is being changed on this host", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn remove_profile_device(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name, device)): Path<(String, String, String)>,
    InProject(project): InProject,
    query: Result<Query<Version>, QueryRejection>,
) -> Result<Accepted, ApiError> {
    let Ok(Query(Version { version })) = query else {
        return Err(ApiError::BAD_QUERY);
    };
    let change = |draft: &mut Draft| {
        remove_device(draft, &device)
            .map_err(|_| ApiError::bad_request("name: not a device of the profile"))
    };
    save(&state, user, &host, &project, &name, &version, change).await
}

/// `GET /api/v1/hosts/{host}/profiles/{profile}/yaml` → [`YamlDocument`], read
/// live. Not cached by browsers: it can hold passwords.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/profiles/{profile}/yaml",
    operation_id = "getProfileYaml",
    summary = "Show a profile as YAML",
    tag = "profiles",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("profile" = String, Path, description = "Profile name"),
        ProjectQuery,
    ),
    responses(
        (status = 200, description = "`description`, `config` and `devices`", body = YamlDocument),
        (status = 400, description = "Bad profile or project name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`)", body = ErrorResponse),
        (status = 404, description = "No such host or profile", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or its agent is too old (`agent_too_old`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn get_profile_yaml(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
) -> Result<impl IntoResponse, ApiError> {
    let path = checked_path(&state, &host, &project, &name).await?;
    let read = incus::get_tagged(&state.registry, &host, &path)
        .await
        .map_err(missing("no such profile"))?;
    let document = YamlDocument {
        version: version(&read.value),
        yaml: to_yaml(&Draft::from_record(&read.value), PROFILE),
    };
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(document),
    ))
}

/// `PUT .../profiles/{profile}/yaml` → `202 {job_id}`: the profile is what the
/// YAML says.
#[utoipa::path(
    put,
    path = "/api/v1/hosts/{host}/profiles/{profile}/yaml",
    operation_id = "setProfileYaml",
    summary = "Change a profile by its YAML",
    tag = "profiles",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("profile" = String, Path, description = "Profile name"),
        ProjectQuery,
    ),
    request_body = YamlDocument,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name, body or YAML. The message has the line of the YAML, or the key, and never a value; for a body of the wrong shape or over 2 MiB it says only that", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), a change that gives the profile or an instance that has it more access to the host without a fresh TOTP (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, profile or network", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), or `conflict`: it was changed meanwhile, Incus doesn't show what an instance that has it gets from it, or something else is being changed on this host", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn set_profile_yaml(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    request: Result<Json<YamlDocument>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = unquoted(request)?;
    let change = |draft: &mut Draft| {
        let new = from_yaml(&req.yaml, PROFILE).map_err(ApiError::bad_request)?;
        check_lines(draft, &new).map_err(ApiError::bad_request)?;
        *draft = new;
        Ok(())
    };
    save(&state, user, &host, &project, &name, &req.version, change).await
}
