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
use crate::oci::lock::Claim;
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
    /// Its name: `<name>-old`, or where a rename that was cut short left it.
    at: String,
}

/// What a rename writes, see [`Rename::order`].
#[derive(Clone, Copy, PartialEq)]
enum Part {
    /// The instance gets its new name.
    Instance,
    /// The kept version gets `<to>-old`.
    Move,
    /// The kept version says that it is `to`'s.
    Mark,
}

pub(super) fn old(name: &str) -> String {
    format!("{name}-old")
}

impl Rename {
    /// The instance may have the name that the kept version gets, as `db-old`
    /// that becomes `db`: then it has to go first.
    fn order(&self) -> &'static [Part] {
        match self.kept {
            None => &[Part::Instance],
            Some(_) if old(&self.to) == self.name => &[Part::Instance, Part::Move, Part::Mark],
            Some(_) => &[Part::Move, Part::Mark, Part::Instance],
        }
    }

    /// The write of `part`; `None` if there is nothing to do.
    fn step(&self, part: Part) -> Option<Step> {
        let Rename { name, to, uuid, .. } = self;
        let there = old(to);
        match (part, &self.kept) {
            (Part::Instance, _) => Some(Step::rename(name, to, uuid)),
            (Part::Move, Some(kept)) if kept.at != there => {
                Some(Step::rename(&kept.at, &there, &kept.uuid))
            }
            (Part::Mark, Some(_)) => Some(Step::mark(&there, to)),
            _ => None,
        }
    }

    /// Every name that it reads or writes.
    fn names(&self) -> Vec<String> {
        let (name, to) = (&self.name, &self.to);
        let mut names = vec![name.clone(), old(name), format!("{name}-new")];
        names.extend([to.clone(), old(to)]);
        names.extend(self.kept.as_ref().map(|kept| kept.at.clone()));
        names
    }

    /// What finishes it, for a message that may leave the two apart. Once the
    /// instance is `renamed`, this can't be asked for again.
    fn finish(&self, renamed: bool) -> String {
        let Rename { name, to, .. } = self;
        match renamed {
            true => format!("renaming {to} to another name and back finishes it"),
            false => format!("renaming {name} to {to} again finishes it"),
        }
    }

    /// The message where nothing says how the write of `part` ended.
    fn unknown(&self, part: Part, why: &str) -> String {
        let Rename { name, to, .. } = self;
        let there = old(to);
        let Some(kept) = &self.kept else {
            return format!("{why}; {name} may be renamed to {to}");
        };
        let again = self.finish(false);
        let left = match (part, there == *name) {
            (Part::Move, false) => format!(
                "{} may be renamed to {there}; {name} was not renamed; {again}",
                kept.at
            ),
            (Part::Mark, false) => {
                format!("the kept version is {there} now; {name} was not renamed; {again}")
            }
            (Part::Instance, false) => format!(
                "{name} may be renamed to {to}; its kept version is {there} now; \
                 if {name} still has its name, {again}"
            ),
            (Part::Instance, true) => format!(
                "{name} may be renamed to {to}; its kept version is still {}; \
                 if {name} still has its name, {again}; else {}",
                kept.at,
                self.finish(true)
            ),
            (Part::Move | Part::Mark, true) => format!(
                "{name} is {to} now; the kept version may not have followed; {}",
                self.finish(true)
            ),
        };
        format!("{why}; {left}")
    }
}

fn taken(name: &str) -> ApiError {
    ApiError::conflict(format!("there is already an instance named {name}"))
}

/// The kept version of the instance of `record` under another name than
/// `<name>-old`, where a rename that was cut short left it: its `successor`
/// tells. A rename only ever leaves a name ending in `-old`; a copy of the
/// version, or one renamed to keep it, has the same marks under any name.
async fn elsewhere(
    target: &Target,
    name: &str,
    record: &Value,
) -> Result<Option<(String, Value)>, ApiError> {
    if uuid(record).is_empty() {
        return Ok(None);
    }
    let list = target
        .call("GET", "/1.0/instances?recursion=1", None)
        .await?;
    let list: Vec<&Value> = list.as_array().into_iter().flatten().collect();
    // A restored snapshot brings back the uuid of the instance it was copied
    // from. A version whose own instance is still there is left to that one.
    let owned = |version: &Value| {
        let of = config_value(version, PREVIOUS_OF);
        of != name
            && list
                .iter()
                .any(|it| it["name"] == of && uuid(it) == uuid(record))
    };
    let mut found = (list.iter().copied())
        .filter(|other| {
            config_value(other, SUCCESSOR) == uuid(record)
                && !config_value(other, PREVIOUS_OF).is_empty()
                && !owned(other)
        })
        .filter_map(|other| Some((other["name"].as_str()?, other)))
        .filter(|(at, _)| at.ends_with("-old"))
        .map(|(at, other)| (at.to_owned(), other.clone()));
    let first = found.next();
    if let (Some((one, _)), Some((two, _))) = (&first, found.next()) {
        return Err(ApiError::conflict(format!(
            "{one} and {two} are both marked as the kept version of {name}; delete one first"
        )));
    }
    Ok(first)
}

/// The kept version of the instance `name`, of `record`, and where it is:
/// `<name>-old`, or where a rename that was cut short left it.
pub(super) async fn kept_of(
    target: &Target,
    name: &str,
    record: &Value,
) -> Result<Option<(String, Value)>, ApiError> {
    let at = old(name);
    let kept = target.find(&at).await?;
    let kept =
        kept.filter(|kept| config_value(kept, PREVIOUS_OF) == name && is_kept_for(kept, record));
    match kept {
        Some(kept) => Ok(Some((at, kept))),
        None => elsewhere(target, name, record).await,
    }
}

/// What is to be renamed; an error if it can't be. A kept version that is found
/// elsewhere is added to the claim.
async fn check(
    target: &mut Target,
    claim: &mut Claim,
    name: &str,
    to: &str,
) -> Result<Rename, ApiError> {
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

    let kept = kept_of(target, name, &record).await?;
    if let Some((at, _)) = &kept {
        claim.also(&target.project.key(at))?;
    }
    // Free, unless the instance itself has that name and gives it up, or its
    // kept version is there already.
    let there = old(to);
    let is_kept_there = kept.as_ref().is_some_and(|(at, _)| *at == there);
    if there != name && !is_kept_there && target.find(&there).await?.is_some() {
        return Err(taken(&there));
    }
    let kept = match kept {
        Some((at, kept)) => {
            hide_secrets(target, &kept);
            stopped(&at, &kept)?;
            let uuid = uuid(&kept).to_owned();
            Some(Kept { uuid, at })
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
pub(super) enum Step {
    Rename {
        from: String,
        to: String,
        uuid: String,
    },
    /// Say whose kept version `name` is.
    Mark { name: String, of: String },
}

impl Step {
    pub(super) fn rename(from: &str, to: &str, uuid: &str) -> Step {
        Step::Rename {
            from: from.to_owned(),
            to: to.to_owned(),
            uuid: uuid.to_owned(),
        }
    }

    fn mark(name: &str, of: &str) -> Step {
        Step::Mark {
            name: name.to_owned(),
            of: of.to_owned(),
        }
    }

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

    fn names(&self) -> Vec<&str> {
        match self {
            Step::Rename { from, to, .. } => vec![from, to],
            Step::Mark { name, .. } => vec![name],
        }
    }

    /// Whether the host shows that it is done; `None` if it can't tell.
    async fn is_done(&self, target: &Target) -> Option<bool> {
        match self {
            Step::Rename { from, to, uuid } => {
                if let Some(record) = target.read(from).await.ok()? {
                    return is_same(&record, uuid).then_some(false);
                }
                let there = target.read(to).await.ok()??;
                is_same(&there, uuid).then_some(true)
            }
            Step::Mark { name, of } => {
                let record = target.read(name).await.ok()??;
                Some(config_value(&record, PREVIOUS_OF) == of)
            }
        }
    }
}

/// Make the step. Whatever Incus or the link says, it is done if the host shows
/// so: Incus can fail after it has renamed. `Some` then is what Incus reported.
pub(super) async fn make(target: &Target, step: &Step) -> Result<Option<String>, NotDone> {
    let (method, path, body) = step.request();
    let Err(not) = target.send_and_follow(method, &path, Some(body)).await else {
        return Ok(None);
    };
    // Where its end got lost, only once nothing runs on the instance any more.
    if matches!(not, NotDone::Unknown(_)) && target.wait_idle(&step.names()).await.is_err() {
        return Err(not);
    }
    match (step.is_done(target).await, not) {
        (Some(true), NotDone::Failed(e)) => Ok(Some(e.message)),
        (Some(true), NotDone::Unknown(_)) => Ok(None),
        (Some(false), not) => Err(not),
        (None, NotDone::Failed(e) | NotDone::Unknown(e)) => Err(NotDone::Unknown(e)),
    }
}

/// Wait, as a rollback does, for what a hub that died left running on the names
/// of `rename`, and for Incus to clean up after those `to_rename` that crashed.
async fn wait(target: &Target, rename: &Rename, to_rename: &[&str]) -> Result<(), String> {
    let names = rename.names();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    target.wait_idle(&names).await?;
    for name in to_rename {
        target.wait_cleanup(name).await?;
    }
    Ok(())
}

/// Put back the parts `done` after `why`, which Incus says failed, and give the
/// message for the job: the kept version to `<name>-old`, then the instance.
/// The mark goes first: under its old name with the new mark it would be
/// nobody's.
async fn back(target: &Target, rename: &Rename, done: &[Part], why: &str) -> String {
    let Rename { name, to, uuid, .. } = rename;
    let renamed = done.contains(&Part::Instance);
    let there = old(to);
    let mut steps = Vec::new();
    if let Some(kept) = rename.kept.as_ref().filter(|_| done.contains(&Part::Move)) {
        steps.push((Part::Mark, Step::mark(&there, name)));
        steps.push((Part::Move, Step::rename(&there, &old(name), &kept.uuid)));
    }
    if renamed {
        steps.push((Part::Instance, Step::rename(to, name, uuid)));
    }
    if steps.is_empty() {
        return why.to_owned();
    }
    // Where going back stops at `part`.
    let failed = |part: Part, e: &str, is: &str| {
        let left = match part {
            Part::Instance => format!("{name} {is} {to} now"),
            _ if renamed => format!("the kept version {is} {there} now; {name} is {to} now"),
            _ => format!("the kept version {is} {there} now"),
        };
        let finish = rename.finish(renamed);
        format!("{why}; going back failed: {e}; {left}; {finish}")
    };
    let to_rename: Vec<&str> = (steps.iter())
        .filter_map(|(_, step)| match step {
            Step::Rename { from, .. } => Some(from.as_str()),
            Step::Mark { .. } => None,
        })
        .collect();
    if let Err(e) = wait(target, rename, &to_rename).await {
        return failed(steps[0].0, &e, "is");
    }
    for (part, step) in &steps {
        match make(target, step).await {
            Ok(_) => {}
            Err(NotDone::Failed(e)) => return failed(*part, &e.message, "is"),
            Err(NotDone::Unknown(e)) => return failed(*part, &e.message, "may be"),
        }
    }
    why.to_owned()
}

/// Make the writes of the rename. What Incus says has failed is undone. What
/// may still happen is left, and the message says what that can be.
async fn write(target: &Target, rename: &Rename) -> Result<(), String> {
    let order = rename.order();
    let mut reported = None;
    for (i, &part) in order.iter().enumerate() {
        let Some(step) = rename.step(part) else {
            continue;
        };
        match make(target, &step).await {
            Ok(said) => reported = reported.or(said),
            Err(NotDone::Failed(e)) => {
                return Err(back(target, rename, &order[..i], &e.message).await);
            }
            Err(NotDone::Unknown(e)) => return Err(rename.unknown(part, &e.message)),
        }
    }
    match reported {
        None => Ok(()),
        Some(why) => Err(format!(
            "renamed to {}, but Incus reported: {why}",
            rename.to
        )),
    }
}

/// The `instance.rename` job. What the request checked is read again once
/// nothing else is at work on it.
async fn run(mut target: Target, mut claim: Claim, checked: Rename) -> Result<(), String> {
    let mut to_rename = vec![checked.name.as_str()];
    to_rename.extend(checked.kept.as_ref().map(|kept| kept.at.as_str()));
    wait(&target, &checked, &to_rename).await?;
    let rename = check(&mut target, &mut claim, &checked.name, &checked.to)
        .await
        .map_err(|e| e.message.into_owned())?;
    // First, and not at all without it: a `.rdp` file is for the instance that
    // had the name when it was made.
    let names = rename.names();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let (state, project) = (&target.state, target.project.name());
    (state.rdp)
        .revoke_instances(&state.db, &target.host, project, &names)
        .await?;
    write(&target, &rename).await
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
    let mut claim = state
        .locks
        .claim_rename(&host, &project.key(&name), &project.key(&to))?;
    let mut target = Target::new(state.clone(), host.clone(), project.clone());
    let checked = check(&mut target, &mut claim, &name, &to).await?;
    let job = NewJob::new("instance.rename", &host)
        .target(&name)
        .project(&project);
    let caller = Caller::Person(user);
    let run = run(target, claim, checked);
    Ok(target::spawn_host_job(&state, &caller, job, run))
}
