//! `/api/v1/hosts/{host}/instances/{name}/rename`: another name for a stopped
//! instance, as a job. The version that its last update kept is renamed with
//! it, and its mark follows.

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::incus::NotDone;
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::oci::steps::{
    NEW_FOR, PREVIOUS_OF, SUCCESSOR, Target, config_value, is_kept_for, is_same, is_version, uuid,
};
use crate::oci::update::hide_secrets;
use crate::projects::moving::stopped;
use crate::projects::{InProject, ProjectQuery};
use crate::storage;

#[derive(Deserialize, ToSchema)]
pub struct RenameInstance {
    /// The new name: 1 to 59 letters, digits or `-`, starting with a letter and
    /// not ending with `-`.
    to: String,
}

/// A rename that was checked, with its names held.
struct Rename {
    name: String,
    to: String,
    uuid: String,
    kept: Option<Kept>,
}

/// The version that the last update of the instance kept.
struct Kept {
    uuid: String,
    /// A rename to `to` that was cut short has renamed it already.
    moved: bool,
}

impl Rename {
    /// For a message that may leave the two apart.
    fn again(&self) -> String {
        let Rename { name, to, .. } = self;
        format!("renaming {name} to {to} again finishes it")
    }
}

fn old(name: &str) -> String {
    format!("{name}-old")
}

fn taken(name: &str) -> ApiError {
    ApiError::conflict(format!("there is already an instance named {name}"))
}

/// What is to be renamed; an error if it can't be.
async fn check(target: &mut Target, name: &str, to: &str) -> Result<Rename, ApiError> {
    let record = target.find(name).await?;
    let record = record.ok_or(ApiError::INSTANCE_NOT_FOUND)?;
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
                "{name} is a version of {of} and can't be renamed"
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
    if target.find(to).await?.is_some() {
        return Err(taken(to));
    }

    let kept = target.find(&old(name)).await?;
    let mut kept = kept
        .filter(|kept| config_value(kept, PREVIOUS_OF) == name && is_kept_for(kept, &record))
        .map(|kept| (old(name), kept, false));
    // The instance itself may have that name, and gives it up.
    let there = match old(to) == name && kept.is_none() {
        true => None,
        false => target.find(&old(to)).await?,
    };
    if let Some(there) = there {
        // Its own kept version, from a rename that was cut short.
        let is_own = kept.is_none()
            && !uuid(&record).is_empty()
            && config_value(&there, SUCCESSOR) == uuid(&record)
            && [name, to].contains(&config_value(&there, PREVIOUS_OF));
        if !is_own {
            return Err(taken(&old(to)));
        }
        kept = Some((old(to), there, true));
    }
    let kept = match kept {
        Some((at, kept, moved)) => {
            hide_secrets(target, &kept);
            stopped(&at, &kept)?;
            let uuid = uuid(&kept).to_owned();
            Some(Kept { uuid, moved })
        }
        None => None,
    };
    Ok(Rename {
        name: name.to_owned(),
        to: to.to_owned(),
        uuid: uuid(&record).to_owned(),
        kept,
    })
}

/// One write of a rename.
enum Step<'a> {
    Rename {
        from: &'a str,
        to: &'a str,
        uuid: &'a str,
    },
    /// Say whose kept version `name` is.
    Mark { name: &'a str, of: &'a str },
}

impl Step<'_> {
    fn request(&self) -> (&'static str, String, Value) {
        let path = |name: &str| format!("/1.0/instances/{name}");
        match self {
            Step::Rename { from, to, .. } => ("POST", path(from), json!({"name": to})),
            Step::Mark { name, of } => {
                let config = json!({"config": {PREVIOUS_OF: of}});
                ("PATCH", path(name), config)
            }
        }
    }

    /// Whether Incus shows that it is done.
    async fn is_done(&self, target: &Target) -> bool {
        match self {
            Step::Rename { from, to, uuid } => matches!(
                (target.find(from).await, target.find(to).await),
                (Ok(None), Ok(Some(there))) if is_same(&there, uuid)
            ),
            Step::Mark { name, of } => matches!(
                target.find(name).await,
                Ok(Some(record)) if config_value(&record, PREVIOUS_OF) == *of
            ),
        }
    }
}

/// Make the step. Where its end got lost, the host says whether it is done once
/// nothing runs on the instance any more.
async fn make(target: &Target, step: Step<'_>) -> Result<(), NotDone> {
    let (method, path, body) = step.request();
    let Err(not) = target.send_and_follow(method, &path, Some(body)).await else {
        return Ok(());
    };
    if let NotDone::Unknown(_) = not {
        let names = match step {
            Step::Rename { from, to, .. } => vec![from, to],
            Step::Mark { name, .. } => vec![name],
        };
        if target.wait_idle(&names).await.is_ok() && step.is_done(target).await {
            return Ok(());
        }
    }
    Err(not)
}

/// Put the kept version back after `why`, which Incus says failed, and give the
/// message for the job. Its mark goes first: under its old name with the new
/// mark it would be nobody's.
async fn back(target: &Target, rename: &Rename, kept: &Kept, why: &str) -> String {
    let Rename { name, to, .. } = rename;
    let (from, there) = (old(name), old(to));
    let mark = Step::Mark {
        name: &there,
        of: name,
    };
    let unmove = Step::Rename {
        from: &there,
        to: &from,
        uuid: &kept.uuid,
    };
    for step in [mark, unmove] {
        let (e, is) = match make(target, step).await {
            Ok(()) => continue,
            Err(NotDone::Failed(e)) => (e, "is"),
            Err(NotDone::Unknown(e)) => (e, "may be"),
        };
        return format!(
            "{why}; going back failed: {e}; the kept version {is} {there} now; {}",
            rename.again()
        );
    }
    why.to_owned()
}

/// The `instance.rename` job: the kept version, its mark, then the instance.
/// What Incus says has failed is undone. What may still happen is left, and
/// the message says what that can be.
async fn run(target: &Target, rename: &Rename) -> Result<(), String> {
    let Rename {
        name,
        to,
        uuid,
        kept,
    } = rename;
    if let Some(kept) = kept {
        let (from, there) = (old(name), old(to));
        if !kept.moved {
            let step = Step::Rename {
                from: &from,
                to: &there,
                uuid: &kept.uuid,
            };
            make(target, step).await.map_err(|not| match not {
                NotDone::Failed(e) => e.message,
                NotDone::Unknown(e) => format!(
                    "{e}; {from} may be renamed to {there}; {name} was not renamed; {}",
                    rename.again()
                ),
            })?;
        }
        let mark = Step::Mark {
            name: &there,
            of: to,
        };
        match make(target, mark).await {
            Ok(()) => {}
            Err(NotDone::Failed(e)) => return Err(back(target, rename, kept, &e.message).await),
            Err(NotDone::Unknown(e)) => {
                return Err(format!(
                    "{e}; the kept version is {there} now; {name} was not renamed; {}",
                    rename.again()
                ));
            }
        }
    }
    let step = Step::Rename {
        from: name,
        to,
        uuid,
    };
    match make(target, step).await {
        Ok(()) => Ok(()),
        Err(NotDone::Failed(e)) => Err(match kept {
            Some(kept) => back(target, rename, kept, &e.message).await,
            None => e.message,
        }),
        Err(NotDone::Unknown(e)) => {
            let kept = match kept {
                Some(_) => format!(
                    "; its kept version is {} now; if {name} still has its name, {}",
                    old(to),
                    rename.again()
                ),
                None => String::new(),
            };
            Err(format!("{e}; {name} may be renamed to {to}{kept}"))
        }
    }
}

/// `POST .../{name}/rename` → `202 {job_id}`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/rename",
    operation_id = "renameInstance",
    summary = "Rename a stopped instance",
    description = "The version that its last update kept is renamed with it. Asking again finishes a rename that was cut short.",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = RenameInstance,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad instance name, project or new name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or instance", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is from before projects (`agent_too_old`), or the instance runs, is a kept or unfinished version, or its update was cut short, the new name or its `-old` is taken, or something else is running on one of the two names (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn rename(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    request: Result<Json<RenameInstance>, JsonRejection>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let RenameInstance { to } = storage::volumes::body(request)?;
    if !target::valid_new_name(&to) {
        let message = target::BAD_NEW_NAME.replacen("name:", "to:", 1);
        return Err(ApiError::bad_request(message));
    }
    if to == name {
        return Err(ApiError::bad_request("to: it has that name"));
    }
    target::check(&state, &host, &project, &name).await?;
    // Before the reads, so that what was read is still there when the job runs.
    let claim = state
        .locks
        .claim_rename(&host, &project.key(&name), &project.key(&to))?;
    let mut target = Target::new(state.clone(), host.clone(), project.clone());
    let checked = check(&mut target, &name, &to).await?;
    let job = NewJob::new("instance.rename", &host)
        .target(&name)
        .project(&project);
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, async move {
        let _claim = claim;
        run(&target, &checked).await
    }))
}
