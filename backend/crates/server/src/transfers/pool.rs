//! `/api/v1/hosts/{host}/instances/{name}/pool`: a stopped instance to another
//! storage pool of its host, as a job, together with the version that its last
//! update kept.
//!
//! Incus moves one in three steps: it copies it under a temporary name
//! (`move-of-…`, made from the uuid), deletes the source, and gives the copy
//! the name. The instance keeps its config, MACs, uuid and snapshots, and has a
//! root disk of its own afterwards, also where a profile gave it.

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::rename::{self, Step, old};
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::incus::{self, NotDone};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::oci::lock::Claim;
use crate::oci::steps::{
    NEW_FOR, PREVIOUS_OF, SUCCESSOR, Target, config_value, is_same, is_version, uuid,
};
use crate::oci::update::hide_secrets;
use crate::projects::moving::stopped;
use crate::projects::{InProject, ProjectQuery};
use crate::storage;

#[derive(Deserialize, ToSchema)]
pub struct MoveToPool {
    /// The storage pool it goes to.
    pool: String,
}

/// What Incus's name for the copy of a move starts with.
const TEMPORARY: &str = "move-of-";

/// The instance, or its kept version, as a move finds it.
struct Moving {
    uuid: String,
    /// Its name now.
    at: String,
    /// The name it is to have: `at`, but for one that a move that was cut short
    /// left under its temporary name.
    name: String,
    /// The pool of its root disk.
    pool: String,
}

impl Moving {
    fn new(at: String, name: String, record: &Value) -> Moving {
        Moving {
            uuid: uuid(record).to_owned(),
            at,
            name,
            pool: pool_of(record).to_owned(),
        }
    }
}

fn pool_of(record: &Value) -> &str {
    let devices = record["expanded_devices"].as_object().into_iter().flatten();
    let mut disks = devices.map(|(_, device)| device);
    let root = disks.find(|device| device["type"] == "disk" && device["path"] == "/");
    root.and_then(|root| root["pool"].as_str())
        .unwrap_or_default()
}

/// The first instance under a temporary name of Incus that `is` the one. Where
/// it stands for one that is gone, `is` also asks for the pool of the move:
/// Incus leaves its copy there.
async fn temporary(
    target: &Target,
    is: impl Fn(&Value) -> bool,
) -> Result<Option<(String, Value)>, ApiError> {
    let list = target
        .call("GET", "/1.0/instances?recursion=1", None)
        .await?;
    let mut all = list.as_array().into_iter().flatten();
    Ok(all.find_map(|record| {
        let at = record["name"].as_str()?;
        (at.starts_with(TEMPORARY) && is(record)).then(|| (at.to_owned(), record.clone()))
    }))
}

/// The instance `name` and its kept version, which goes first; an error if they
/// can't move to `pool`. What is found under another name is added to the
/// claim.
async fn check(
    target: &mut Target,
    claim: &mut Claim,
    name: &str,
    pool: &str,
) -> Result<Vec<Moving>, ApiError> {
    let kept_name = old(name);
    let (at, record) = match target.find(name).await? {
        Some(record) => (name.to_owned(), record),
        // Left under its temporary name, its kept version tells which it is.
        None => {
            let kept = target.find(&kept_name).await?;
            let kept = kept.filter(|kept| config_value(kept, PREVIOUS_OF) == name);
            let successor = kept.as_ref().map(|kept| config_value(kept, SUCCESSOR));
            let successor = successor.unwrap_or_default();
            let found = match successor {
                "" => None,
                _ => {
                    let is_it = |other: &Value| uuid(other) == successor && pool_of(other) == pool;
                    temporary(target, is_it).await?
                }
            };
            found.ok_or(ApiError::INSTANCE_NOT_FOUND)?
        }
    };
    hide_secrets(target, &record);
    for mark in [NEW_FOR, PREVIOUS_OF] {
        let of = config_value(&record, mark);
        if of == name {
            return Err(ApiError::conflict(format!(
                "the last update of {name} was cut short: roll it back first"
            )));
        }
        if !of.is_empty() {
            return Err(ApiError::conflict(format!(
                "{name} is a version of {of}: move that one"
            )));
        }
    }
    let leftover = target.find(&format!("{name}-new")).await?;
    if leftover.is_some_and(|new| is_version(&new, name)) {
        return Err(ApiError::conflict(format!(
            "an update of {name} was cut short: roll it back or update it again first"
        )));
    }
    stopped(name, &record)?;

    let kept = match rename::kept_of(target, name, &record).await? {
        Some((at, kept)) => Some((at.clone(), at, kept)),
        None => {
            let successor = uuid(&record);
            let is_its = |other: &Value| {
                !successor.is_empty()
                    && pool_of(other) == pool
                    && config_value(other, SUCCESSOR) == successor
                    && !config_value(other, PREVIOUS_OF).is_empty()
            };
            match temporary(target, is_its).await? {
                Some((at, kept)) => {
                    if target.find(&kept_name).await?.is_some() {
                        return Err(ApiError::conflict(format!(
                            "there is already an instance named {kept_name}"
                        )));
                    }
                    Some((at, kept_name, kept))
                }
                None => None,
            }
        }
    };
    let mut moving = Vec::new();
    if let Some((at, name, kept)) = kept {
        claim.also(&target.project.key(&at))?;
        hide_secrets(target, &kept);
        stopped(&at, &kept)?;
        moving.push(Moving::new(at, name, &kept));
    }
    claim.also(&target.project.key(&at))?;
    moving.push(Moving::new(at, name.to_owned(), &record));
    Ok(moving)
}

/// Wait, as a rename does, for what a hub that died left running on the names,
/// and for Incus to clean up after those `moving` that crashed.
async fn wait(target: &Target, name: &str, moving: &[&Moving]) -> Result<(), String> {
    let (kept, new) = (old(name), format!("{name}-new"));
    let mut names = vec![name, &kept, &new];
    for one in moving {
        names.extend([one.at.as_str(), one.name.as_str()]);
    }
    target.wait_idle(&names).await?;
    for one in moving {
        target.wait_cleanup(&one.at).await?;
    }
    Ok(())
}

/// An error if a copy that a move left behind is in the way: Incus would take
/// its name again. It may be the only whole one, as where the delete of its
/// source failed half way, so it isn't deleted here.
async fn check_leftovers(
    target: &Target,
    name: &str,
    moving: &[Moving],
    pool: &str,
) -> Result<(), String> {
    for one in moving.iter().filter(|one| one.pool != pool) {
        let is_copy = |other: &Value| {
            !one.uuid.is_empty() && uuid(other) == one.uuid && other["name"] != *one.at
        };
        let found = temporary(target, is_copy).await;
        if let Some((copy, _)) = found.map_err(|e| e.message.into_owned())? {
            let of = &one.name;
            return Err(format!(
                "{copy} is left from a move of {of} that was cut short: if {of} is whole, \
                 delete {copy} and move {name} again"
            ));
        }
    }
    Ok(())
}

/// How a move of one didn't succeed, with Incus's message.
enum Stop {
    /// Incus says that it failed, and it isn't moved.
    Failed(String),
    /// Nothing says how it ended.
    Unknown(String),
    /// It is moved, but still under this temporary name.
    Unnamed(String, String),
}

/// What the host shows after a move that didn't succeed.
enum Found {
    Moved,
    NotMoved,
    /// Moved, and under this temporary name: Incus deleted the source and
    /// didn't rename the copy.
    Unnamed(String),
    CannotTell,
}

async fn look(target: &Target, name: &str, id: &str, pool: &str) -> Found {
    match target.read(name).await {
        Ok(Some(record)) if is_same(&record, id) => match pool_of(&record) == pool {
            true => Found::Moved,
            false => Found::NotMoved,
        },
        Ok(None) if !id.is_empty() => {
            let is_it = |other: &Value| uuid(other) == id && pool_of(other) == pool;
            match temporary(target, is_it).await {
                Ok(Some((at, _))) => Found::Unnamed(at),
                _ => Found::CannotTell,
            }
        }
        _ => Found::CannotTell,
    }
}

/// Move the instance `name`, of uuid `id`, to `pool`. Whatever Incus or the
/// link says, it is moved if the host shows so. `Some` then is what Incus
/// reported.
async fn move_one(
    target: &Target,
    name: &str,
    id: &str,
    pool: &str,
) -> Result<Option<String>, Stop> {
    let path = format!("/1.0/instances/{name}");
    let body = json!({"name": name, "migration": true, "pool": pool});
    let Err(not) = target.send_and_follow("POST", &path, Some(body)).await else {
        return Ok(None);
    };
    let (failed, why) = match not {
        NotDone::Failed(e) => (true, e.message),
        NotDone::Unknown(e) => (false, e.message),
    };
    // Where its end got lost, only once nothing runs on it any more.
    if !failed && target.wait_idle(&[name]).await.is_err() {
        return Err(Stop::Unknown(why));
    }
    match look(target, name, id, pool).await {
        Found::Moved => {}
        Found::NotMoved if failed => return Err(Stop::Failed(with_limit_note(why))),
        Found::NotMoved | Found::CannotTell => return Err(Stop::Unknown(why)),
        // What is left of Incus's move is made here.
        Found::Unnamed(at) => {
            let step = Step::rename(&at, name, id);
            if rename::make(target, &step).await.is_err() {
                return Err(Stop::Unnamed(why, at));
            }
        }
    }
    Ok(failed.then_some(why))
}

/// Add a clear note when Incus refuses the temporary copy because of a
/// project's aggregate limit (`limits.cpu`, `limits.memory`, `limits.disk`).
fn with_limit_note(why: String) -> String {
    if why.contains("Reached maximum aggregate value") {
        format!(
            "{why}. Incus needs room for a temporary copy inside the project during a move: \
             temporarily raise or remove this limit under Projects, move the instance, then set \
             it back."
        )
    } else {
        why
    }
}

/// The message for one that is on `pool` under the temporary name `at`. A
/// rename takes no version, so one with a kept version is moved again.
fn unnamed(why: &str, one: &Moving, at: &str, name: &str, pool: &str, alone: bool) -> String {
    let finish = match alone {
        true => format!("renaming {at} to {name} finishes it"),
        false => format!("moving {name} to {pool} again finishes it"),
    };
    let is = &one.name;
    format!("{why}; {is} is on {pool} now, under the name {at}: {finish}")
}

/// Put the kept version back, if the job moved it, after `why`, which Incus
/// says failed, and give the job's message.
async fn back(
    target: &Target,
    name: &str,
    pool: &str,
    moved: Option<&Moving>,
    why: String,
) -> String {
    let Some(kept) = moved else {
        return why;
    };
    let failed = |e: &str, is: &str| {
        format!(
            "{why}; going back failed: {e}; the kept version {is} on {pool} now; \
             moving {name} to {pool} again finishes it"
        )
    };
    if let Err(e) = wait(target, name, &[kept]).await {
        return failed(&e, "is");
    }
    match move_one(target, &kept.name, &kept.uuid, &kept.pool).await {
        Ok(_) => why,
        Err(Stop::Failed(e)) => failed(&e, "is"),
        Err(Stop::Unknown(e)) => failed(&e, "may be"),
        Err(Stop::Unnamed(e, at)) => {
            let left = unnamed(&e, kept, &at, name, &kept.pool, false);
            format!("{why}; going back failed: {left}")
        }
    }
}

/// Make the writes of the move, the kept version first. What Incus says has
/// failed is undone. What may still happen is left, and the message says what
/// that can be.
async fn write(target: &Target, name: &str, pool: &str, moving: &[Moving]) -> Result<(), String> {
    let alone = moving.len() == 1;
    let mut moved = None;
    let mut reported = None;
    for (i, one) in moving.iter().enumerate() {
        let is_kept = !alone && i == 0;
        if one.at != one.name {
            let step = Step::rename(&one.at, &one.name, &one.uuid);
            if let Err(NotDone::Failed(e) | NotDone::Unknown(e)) = rename::make(target, &step).await
            {
                let why = e.message;
                return Err(unnamed(&why, one, &one.at, name, pool, alone));
            }
        }
        if one.pool == pool {
            continue;
        }
        match move_one(target, &one.name, &one.uuid, pool).await {
            Ok(said) => {
                reported = reported.or(said);
                if is_kept {
                    moved = Some(one);
                }
            }
            Err(Stop::Failed(why)) => return Err(back(target, name, pool, moved, why).await),
            Err(Stop::Unnamed(why, at)) => {
                return Err(unnamed(&why, one, &at, name, pool, alone));
            }
            Err(Stop::Unknown(why)) => {
                let is = &one.name;
                let left = match (is_kept, alone) {
                    (true, _) => format!(
                        "{is} may be moved to {pool}; {name} was not moved; \
                         moving {name} to {pool} again finishes it"
                    ),
                    (false, true) => format!("{is} may be moved to {pool}"),
                    (false, false) => format!(
                        "{is} may be moved to {pool}; its kept version is on {pool} now; \
                         if {name} isn't there, moving {name} to {pool} again finishes it"
                    ),
                };
                return Err(format!("{why}; {left}"));
            }
        }
    }
    match reported {
        None => Ok(()),
        Some(why) => Err(format!("moved to {pool}, but Incus reported: {why}")),
    }
}

/// The `instance.pool` job. What the request checked is read again once
/// nothing else is at work on it.
async fn run(
    mut target: Target,
    mut claim: Claim,
    name: String,
    pool: String,
    checked: Vec<Moving>,
) -> Result<(), String> {
    wait(&target, &name, &checked.iter().collect::<Vec<_>>()).await?;
    let moving = check(&mut target, &mut claim, &name, &pool)
        .await
        .map_err(|e| e.message.into_owned())?;
    check_leftovers(&target, &name, &moving, &pool).await?;
    write(&target, &name, &pool, &moving).await
}

/// `POST .../{name}/pool` → `202 {job_id}`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/pool",
    operation_id = "moveInstancePool",
    summary = "Move a stopped instance to another storage pool",
    description = "Its snapshots and the version that its last update kept go with it. It gets a root disk of its own on that pool, also where a profile gave it. Asking again finishes a move that was cut short.",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = MoveToPool,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad instance name or project, or it is on that pool already", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, instance or pool", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is from before projects (`agent_too_old`), or the instance or its kept version runs, it is a kept or unfinished version, its update was cut short, or something else is running on it (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn move_to_pool(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    request: Result<Json<MoveToPool>, JsonRejection>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let MoveToPool { pool } = storage::volumes::body(request)?;
    target::check(&state, &host, &project, &name).await?;
    // Before the reads, so that what was read is still there when the job runs.
    let mut claim = state.locks.claim_rollback(&host, &project.key(&name))?;
    let mut target = Target::new(state.clone(), host.clone(), project.clone());
    let moving = check(&mut target, &mut claim, &name, &pool).await?;
    let pools = incus::get(&state.registry, &host, "/1.0/storage-pools?recursion=1").await?;
    let mut pools = pools.as_array().into_iter().flatten();
    if !pools.any(|record| record["name"] == *pool) {
        return Err(ApiError::not_found("no such pool"));
    }
    if moving
        .iter()
        .all(|one| one.at == one.name && one.pool == pool)
    {
        return Err(ApiError::bad_request("pool: it is on that pool already"));
    }
    let job = NewJob::new("instance.pool", &host)
        .action(&pool)
        .target(&name)
        .project(&project);
    let caller = Caller::Person(user);
    let run = run(target, claim, name, pool, moving);
    Ok(target::spawn_host_job(&state, &caller, job, run))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_note_for_project_aggregate_limit_errors() {
        let raw = r#"Failed requesting instance create on destination: Failed checking if instance creation allowed: Reached maximum aggregate value "2" for "limits.cpu" in project "Windows""#;
        let out = with_limit_note(raw.to_owned());
        assert!(out.starts_with(raw));
        assert!(out.contains("temporary copy inside the project"));
        assert!(out.contains("Projects"));

        let other = "no space left on device";
        assert_eq!(with_limit_note(other.to_owned()), other);
    }
}
