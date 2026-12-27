//! `/api/v1/hosts/{host}/instances/{name}/move`: an instance to another project
//! of its host, as a job, together with the version its last update kept.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::{InProject, Project, ProjectQuery, api};
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::oci::parking::parked;
use crate::oci::steps::{
    NEW_FOR, PREVIOUS_OF, SUCCESSOR, Target, config_value, is_kept_for, is_lost, missing, uuid,
};
use crate::oci::swap::set_config;
use crate::storage;

pub(super) fn routes() -> Router<AppState> {
    let path = "/api/v1/hosts/{host}/instances/{name}/move";
    Router::new().route(path, post(move_instance))
}

#[derive(Deserialize, ToSchema)]
pub struct MoveToProject {
    /// The project it goes to.
    to: String,
}

fn stopped(name: &str, record: &Value) -> Result<(), ApiError> {
    if record["status"] == "Stopped" {
        return Ok(());
    }
    Err(ApiError::conflict(format!(
        "{name} has to be stopped first"
    )))
}

/// The instances to move, in that order; an error if one can't be.
async fn to_move(from: &Target, to: &Target, name: &str) -> Result<Vec<String>, ApiError> {
    let (old, new) = (format!("{name}-old"), format!("{name}-new"));
    let web = from.find(name).await?.ok_or(ApiError::INSTANCE_NOT_FOUND)?;
    for mark in [NEW_FOR, PREVIOUS_OF] {
        let of = config_value(&web, mark);
        if !of.is_empty() {
            return Err(ApiError::conflict(format!(
                "{name} is a version of {of}: move that one, or roll it back first if its \
                 update was cut short"
            )));
        }
    }
    let leftover = from.find(&new).await?;
    if leftover.is_some_and(|new| config_value(&new, NEW_FOR) == name) {
        return Err(ApiError::conflict(format!(
            "an update of {name} was cut short: roll it back or update it again first"
        )));
    }
    stopped(name, &web)?;
    let mut names = Vec::new();
    let kept = from.find(&old).await?;
    if let Some(kept) =
        kept.filter(|kept| config_value(kept, PREVIOUS_OF) == name && is_kept_for(kept, &web))
    {
        stopped(&old, &kept)?;
        names.push(old.clone());
    }
    names.push(name.to_owned());
    for name in [name, &old] {
        let Some(there) = to.find(name).await? else {
            continue;
        };
        // Its own kept version, from a move that was cut short.
        let is_own = name == old
            && names.len() == 1
            && !uuid(&web).is_empty()
            && config_value(&there, SUCCESSOR) == uuid(&web);
        if !is_own {
            let project = to.project.name();
            return Err(ApiError::conflict(format!(
                "{project} already has a {name}"
            )));
        }
    }
    Ok(names)
}

/// Move one stopped instance. A lost link is waited out: Incus goes on with a
/// move that it has started, so where the instance is then says what is left.
async fn move_one(from: &Target, to: &Target, name: &str) -> Result<(), String> {
    let path = format!("/1.0/instances/{name}");
    let body = json!({"name": name, "migration": true, "project": to.project.name()});
    loop {
        match from.call("POST", &path, Some(body.clone())).await {
            Ok(_) => return Ok(()),
            Err(e) if is_lost(&e) => from.wait_idle(&[name]).await?,
            Err(e) => return Err(format!("{name}: {e}")),
        }
        match (from.read(name).await?, to.read(name).await?) {
            (Some(_), None) => {}
            (None, Some(_)) => return Ok(()),
            // Incus copies it, then deletes the first one.
            (Some(_), Some(_)) => {
                return Err(format!(
                    "{name} is in {} and in {} now, as the move was cut short",
                    from.project.name(),
                    to.project.name()
                ));
            }
            (None, None) => return Err(missing(name)),
        }
    }
}

/// Park the kept version, the first of `names` if there are two, for a project
/// with a cap: its limits may not fit beside the container's.
async fn park(from: &Target, to: &Target, names: &[String]) -> Result<(), String> {
    let [old, _] = names else {
        return Ok(());
    };
    if !to.is_capped().await? {
        return Ok(());
    }
    let record = from.read(old).await?.ok_or_else(|| missing(old))?;
    let least = parked(&record);
    if !least.is_empty() {
        from.ensure(&set_config(old, &record, least)).await?;
    }
    Ok(())
}

/// The `instance.move` job. If one can't be moved, those before it go back.
async fn run(from: &Target, to: &Target, names: &[String]) -> Result<(), String> {
    park(from, to, names).await?;
    for (i, name) in names.iter().enumerate() {
        let Err(why) = move_one(from, to, name).await else {
            continue;
        };
        for moved in &names[..i] {
            if let Err(e) = move_one(to, from, moved).await {
                let project = to.project.name();
                return Err(format!(
                    "{why}; {moved} is in {project} now, and stays: {e}"
                ));
            }
        }
        return Err(why);
    }
    Ok(())
}

/// `POST .../{name}/move` → `202 {job_id}`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/move",
    operation_id = "moveInstance",
    summary = "Move a stopped instance to another Incus project",
    description = "The version that its last update kept goes with it.",
    tag = "projects",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = MoveToProject,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad instance name, or not another project", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, instance or project", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is from before projects (`agent_too_old`), or the instance runs, its update was cut short, something else writes to it, or the project has one of that name (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn move_instance(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    request: Result<Json<MoveToProject>, JsonRejection>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let req = storage::volumes::body(request)?;
    let to = Project::named(&req.to)
        .ok_or_else(|| ApiError::bad_request("to: not the name of a project"))?;
    if to == project {
        return Err(ApiError::bad_request("to: it is in that project"));
    }
    target::check(&state, &host, &project, &name).await?;
    target::check_project(&state, &host, &to)?;
    api::read(&state.registry, &host, to.name()).await?;
    // Both, as a swap would: the names, and those of its versions.
    let claims =
        [&project, &to].map(|project| state.locks.claim_rollback(&host, &project.key(&name)));
    let [own, other] = claims;
    let claims = (own?, other?);
    let new_target = |project: &Project| Target::new(state.clone(), host.clone(), project.clone());
    let (from, there) = (new_target(&project), new_target(&to));
    let names = to_move(&from, &there, &name).await?;
    let job = NewJob::new("instance.move", &host)
        .action(to.name())
        .target(&name)
        .project(&project);
    let caller = Caller::Person(user);
    let turn = state.locks.host_wide(&host);
    Ok(target::spawn_host_job(&state, &caller, job, async move {
        let _claims = claims;
        // In the other project the names of its profiles can mean other ones,
        // which a change of a profile goes by.
        let _turn = turn.lock().await;
        run(&from, &there, &names).await
    }))
}
