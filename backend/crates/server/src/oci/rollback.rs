//! `/api/v1/hosts/{host}/instances/{name}/oci/rollback`: back to the version
//! the last update kept, as a job. It also repairs a swap that was cut short.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde_json::{Map, Value};

use crate::app::AppState;
use crate::error::{ApiError, ErrorResponse};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::{Allow, WriteInstances};
use crate::oci::exclusive::{put_aside, saved};
use crate::oci::lock::Claim;
use crate::oci::parking::{is_parked, own_limits, parked, with_limits};
use crate::oci::steps::{
    Change, IMAGE, NEW_FOR, PREVIOUS_OF, Target, config_value, in_the_way, is_disposable,
    is_kept_for, is_version, uuid,
};
use crate::oci::swap::{
    MACS, RUNNING, STOP_SECS, StopBy, macs, make, rename_version, set_both, set_config, swap_from,
    unmarked, without,
};
use crate::oci::update::{clean_up, delete_new, hide_secrets, last_swap, refusal};
use crate::projects::{InProject, ProjectQuery};

/// What is at `<name>`, `<name>-old` and `<name>-new`.
type Found = [Option<Value>; 3];

fn no_kept_version(name: &str) -> String {
    format!("there is no kept version of {name}")
}

fn is_kept(record: &Value, name: &str) -> bool {
    config_value(record, PREVIOUS_OF) == name
}

/// Whether this version ran when it was replaced, or was to run after a swap.
fn is_to_run(record: &Value) -> bool {
    config_value(record, RUNNING) == "true"
}

/// For a failure that leaves the marks.
fn again(why: String) -> String {
    format!("{why}; rolling back again continues it")
}

/// The `instance.rollback` job.
async fn run(mut target: Target, name: String, _claim: Claim) -> Result<(), String> {
    let (old, new) = (format!("{name}-old"), format!("{name}-new"));
    let places = [name.as_str(), &old, &new];
    target.wait_idle(&places).await?;
    let mut found = Found::default();
    for (place, found) in places.iter().zip(&mut found) {
        *found = target.read(place).await?;
        if let Some(record) = found {
            hide_secrets(&mut target, record);
        }
    }
    match &found[0] {
        Some(current) if !is_version(current, &name) => {
            swap_back(&target, places, current, &found).await
        }
        _ => repair(&target, places, &found).await,
    }
}

/// Swap the kept version in for `current`, which becomes the kept one.
async fn swap_back(
    target: &Target,
    [name, old, new]: [&str; 3],
    current: &Value,
    [_, kept, leftover]: &Found,
) -> Result<(), String> {
    let is_other_version = [PREVIOUS_OF, NEW_FOR]
        .iter()
        .any(|mark| !config_value(current, mark).is_empty());
    let kept = kept
        .as_ref()
        .filter(|kept| is_kept(kept, name) && !is_other_version)
        .ok_or_else(|| no_kept_version(name))?;
    // Else `current` is someone else's, made after the instance was deleted. An
    // update copies the image; of a rebuild only the successor tells.
    let image = config_value(current, IMAGE);
    let is_same_image = !image.is_empty() && image == config_value(kept, IMAGE);
    if !is_same_image && !is_kept_for(kept, current) {
        return Err(in_the_way(name));
    }
    if let Some(why) = refusal(name, current, "roll back") {
        return Err(why);
    }
    let status = kept["status"].as_str().unwrap_or_default();
    if status != "Stopped" {
        return Err(format!("{old} is {status}; stop it first"));
    }
    if let Some(leftover) = leftover {
        if !is_disposable(leftover, NEW_FOR, name) {
            return Err(in_the_way(new));
        }
        target.ensure(&delete_new(name)).await?;
    }
    // One that crashed is a main reason to roll back.
    let start = current["status"] == "Running" || is_to_run(kept);
    swap_from(target, name, current, old, start, StopBy::OrForce).await
}

/// Finish what a swap cut short has left: the version it took out of its place
/// (the first with `previous_of`) becomes `name` again. Only ever goes towards
/// that, in an order that leaves a state it can start from again.
async fn repair(target: &Target, places: [&str; 3], found: &Found) -> Result<(), String> {
    let name = places[0];
    let mut versions = (found.iter().enumerate())
        .filter_map(|(i, record)| Some((i, record.as_ref().filter(|r| is_kept(r, name))?)));
    let Some((at, kept)) = versions.next() else {
        return Err(match &found[0] {
            Some(new) if config_value(new, NEW_FOR) == name => finish(target, name, new).await,
            _ => no_kept_version(name),
        });
    };
    let has_another = versions.next().is_some();

    let renames = renames(places, found, at)?;
    let mut blocks = <[Vec<String>; 3]>::default();
    for (record, blocks) in found.iter().zip(&mut blocks) {
        if let Some(record) = record {
            *blocks = target.unshared_blocks(record).await?;
        }
    }
    let mut changes = make_way(places, found, &blocks, at, kept, target.is_capped().await?);
    changes.extend(renames);
    for change in &changes {
        make(target, change).await.map_err(again)?;
    }
    let not_started = bring_up(target, name, kept).await?;
    // From here on it is an ordinary container: another rollback goes on to
    // the other version.
    clean_up_new(target, places, found).await;
    let Some(why) = not_started else {
        return Ok(());
    };
    let next = if has_another {
        format!("; roll back again to go to {}", places[1])
    } else {
        String::new()
    };
    Err(format!(
        "the old version is back, but it didn't start: {why}{next}"
    ))
}

/// Finish the update or rebuild whose `new` version is `name` already, as someone deleted
/// the old one, and give the message for the job.
async fn finish(target: &Target, name: &str, new: &Value) -> String {
    let done = format!(
        "{}, so its {} was finished instead",
        no_kept_version(name),
        last_swap(new)
    );
    match bring_up(target, name, new).await {
        Ok(None) => done,
        Ok(Some(why)) => format!("{done}, but it didn't start: {why}"),
        Err(why) => why,
    }
}

/// Start the version of `record`, which is `name` now, if it is to run, and
/// unmark it. Also if it doesn't start, else every repair would try it again:
/// then this gives the reason. On an error it is still marked.
async fn bring_up(target: &Target, name: &str, record: &Value) -> Result<Option<String>, String> {
    let start_it = Change::Start {
        name: name.to_owned(),
        uuid: uuid(record).to_owned(),
    };
    // Someone may have started it by hand, and the repair stopped it.
    let start = is_to_run(record) || record["status"] == "Running";
    let started = if start {
        target.ensure(&start_it).await
    } else {
        Ok(false)
    };
    let unmark = set_config(name, record, unmarked(record));
    target.ensure(&unmark).await.map_err(again)?;
    if start && started.is_ok() {
        // Once more: until it was unmarked, a reboot left it stopped.
        return Ok(target.ensure(&start_it).await.err());
    }
    Ok(started.err())
}

/// Stop the versions that run, and give the MACs of the container to the one
/// `at` its place, `kept`, with its own limits and the devices it went without.
/// The others go without theirs first (`blocks`: the disks of each that only one
/// can have), and are parked in a project with a cap.
fn make_way(
    places: [&str; 3],
    found: &Found,
    blocks: &[Vec<String>; 3],
    at: usize,
    kept: &Value,
    is_capped: bool,
) -> Vec<Change> {
    let name = places[0];
    let stop = |place: &str| Change::Stop {
        name: place.to_owned(),
        of: name.to_owned(),
        force: false,
        seconds: STOP_SECS,
    };
    let macs_then: Map<String, Value> =
        serde_json::from_str(config_value(kept, MACS)).unwrap_or_default();
    let others: Vec<(&str, &Value, &Vec<String>)> = (0..places.len())
        .filter(|i| *i != at)
        .filter_map(|i| Some((places[i], found[i].as_ref()?, &blocks[i])))
        .filter(|(_, record, _)| is_version(record, name))
        .collect();
    let devices = saved(kept);

    let mut changes = Vec::new();
    for (place, other, _) in &others {
        if other["status"] != "Stopped" {
            changes.push(stop(place));
        }
    }
    // Someone may have started it by hand meanwhile. It can go on running if
    // nothing about it has to change.
    let in_place = at == 0
        && macs_then
            .iter()
            .all(|(key, mac)| kept["config"][key] == *mac)
        && (devices.iter()).all(|(name, device)| kept["devices"][name] == *device);
    if !in_place && kept["status"] != "Stopped" {
        changes.push(stop(places[at]));
    }
    for (place, other, blocks) in &others {
        let mut taken = macs(other);
        taken.retain(|_, mac| macs_then.values().any(|then| then == mac));
        let mut given_up = without(&taken);
        if is_capped {
            given_up.extend(parked(other));
        }
        let (aside, bare) = put_aside(other, blocks);
        given_up.extend(aside);
        if !given_up.is_empty() {
            changes.push(set_both(place, other, given_up, bare));
        }
    }
    let mut own = macs_then;
    if is_parked(kept) {
        own.extend(with_limits(own_limits(kept)));
    }
    changes.push(set_both(places[at], kept, own, devices));
    changes
}

/// The renames that make the kept version `at` its place `name`. An error if
/// something is in the way of one.
fn renames([name, old, new]: [&str; 3], found: &Found, at: usize) -> Result<Vec<Change>, String> {
    let mut renames = Vec::new();
    if at != 0 {
        if found[0].is_some() {
            if at == 2 {
                return Err(in_the_way(name));
            }
            if found[2].is_some() {
                return Err(in_the_way(new));
            }
            renames.push(rename_version(name, new, name));
        }
        renames.push(rename_version([name, old, new][at], name, name));
    }
    // From a rollback cut short. As `<name>-new` it would be in the way of
    // every later update.
    if at != 2 && found[2].as_ref().is_some_and(|r| is_kept(r, name)) {
        if at == 0 && found[1].is_some() {
            return Err(in_the_way(old));
        }
        renames.push(rename_version(new, old, name));
    }
    Ok(renames)
}

/// Delete the unfinished new version of an update, now at `<name>-new`.
async fn clean_up_new(target: &Target, [name, ..]: [&str; 3], found: &Found) {
    let is_new = |record: &Value| config_value(record, NEW_FOR) == name;
    if [&found[0], &found[2]].into_iter().flatten().any(is_new) {
        clean_up(target, &delete_new(name)).await;
    }
}

/// `POST .../{name}/oci/rollback` → `202 {job_id}`: swap the kept version back
/// in, or repair a swap that was cut short. There may be no instance `name`
/// then, so what is wrong with the instances is for the job to say.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/oci/rollback",
    operation_id = "rollbackInstance",
    summary = "Go back to the version that the last update or rebuild of an instance kept",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or an update, a rollback or another write on the container or one of its versions is running (`conflict`)", body = ErrorResponse),
    ),
)]
pub async fn rollback(
    State(state): State<AppState>,
    caller: Allow<WriteInstances>,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    target::check(&state, &host, &project, &name).await?;
    let claim = state.locks.claim_rollback(&host, &project.key(&name))?;
    let target = Target::new(state.clone(), host.clone(), project.clone());
    let job = NewJob::new("instance.rollback", &host)
        .target(&name)
        .project(&project)
        .by(&caller);
    let job_id = state.jobs.spawn(job, run(target, name, claim));
    Ok((StatusCode::ACCEPTED, Json(ActionResponse { job_id })))
}
