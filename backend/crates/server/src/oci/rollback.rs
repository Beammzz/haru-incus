//! `/api/v1/hosts/{host}/instances/{name}/oci/rollback`: back to the version
//! the last update kept, as a job. It also repairs a swap that was cut short.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde_json::{Map, Value};

use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::instances::target::{self, ActionResponse};
use crate::oci::steps::{
    Change, NEW_FOR, PREVIOUS_OF, Target, config_value, in_the_way, is_disposable, is_version, uuid,
};
use crate::oci::swap::{
    self, Claim, MACS, RUNNING, macs, make, rename_version, set_config, swap_from, unmarked,
    without,
};
use crate::oci::update::{clean_up, delete_new, hide_env, refusal};

/// What is at `<name>`, `<name>-old` and `<name>-new`.
type Found = [Option<Value>; 3];

fn no_kept_version(name: &str) -> String {
    format!("there is no kept version of {name}")
}

fn is_kept(record: &Value, name: &str) -> bool {
    config_value(record, PREVIOUS_OF) == name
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
            hide_env(&mut target, record);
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
    if let Some(why) = refusal(name, current) {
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
    swap_from(target, name, current, old, current["status"] == "Running").await
}

/// Finish what a swap cut short has left: the version it took out of its place
/// (the first with `previous_of`) becomes `name` again. Only ever goes towards
/// that, in an order that leaves a state it can start from again.
async fn repair(target: &Target, places: [&str; 3], found: &Found) -> Result<(), String> {
    let name = places[0];
    let (at, kept) = found
        .iter()
        .enumerate()
        .find_map(|(i, record)| Some((i, record.as_ref().filter(|r| is_kept(r, name))?)))
        .ok_or_else(|| no_kept_version(name))?;
    let renames = renames(places, found, at)?;
    let start = config_value(kept, RUNNING) == "true" || kept["status"] == "Running";
    let start_it = Change::Start {
        name: name.to_owned(),
        uuid: uuid(kept).to_owned(),
    };

    let mut changes = make_way(places, found, at, kept);
    changes.extend(renames);
    if start {
        changes.push(start_it.clone());
    }
    changes.push(set_config(name, kept, unmarked(kept)));
    for change in &changes {
        make(target, change)
            .await
            .map_err(|why| format!("{why}; rolling back again continues it"))?;
    }

    // From here on it is an ordinary container: another rollback would go on to
    // the version before it.
    let started = if start {
        // Once more: until it was unmarked, a reboot left it stopped.
        target.ensure(&start_it).await
    } else {
        Ok(())
    };
    clean_up_new(target, places, found).await;
    started.map_err(|why| format!("the old version is back, but it didn't start: {why}"))
}

/// Stop the versions that run, and give the MACs of the container to the one
/// `at` its place, `kept`.
fn make_way(places: [&str; 3], found: &Found, at: usize, kept: &Value) -> Vec<Change> {
    let name = places[0];
    let stop = |place: &str| Change::Stop {
        name: place.to_owned(),
        of: name.to_owned(),
        force: false,
    };
    let saved: Map<String, Value> =
        serde_json::from_str(config_value(kept, MACS)).unwrap_or_default();
    let others: Vec<(&str, &Value)> = (places.into_iter().zip(found).enumerate())
        .filter(|(i, _)| *i != at)
        .filter_map(|(_, (place, record))| Some((place, record.as_ref()?)))
        .filter(|(_, record)| is_version(record, name))
        .collect();

    let mut changes = Vec::new();
    for (place, other) in &others {
        if other["status"] != "Stopped" {
            changes.push(stop(place));
        }
    }
    // Someone may have started it by hand meanwhile. It can go on running if
    // nothing about it has to change.
    let in_place = at == 0 && saved.iter().all(|(key, mac)| kept["config"][key] == *mac);
    if !in_place && kept["status"] != "Stopped" {
        changes.push(stop(places[at]));
    }
    for (place, other) in &others {
        let mut taken = macs(other);
        taken.retain(|_, mac| saved.values().any(|saved| saved == mac));
        if !taken.is_empty() {
            changes.push(set_config(place, other, without(&taken)));
        }
    }
    changes.push(set_config(places[at], kept, saved));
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
    summary = "Go back to the version the last update of an OCI container kept",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or an update or rollback of the container is running (`conflict`)", body = ErrorResponse),
    ),
)]
pub async fn rollback(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name)): Path<(String, String)>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    target::check(&state, &host, &name).await?;
    let claim = swap::claim(&state, &host, &name)?;
    let target = Target::new(state.clone(), host.clone());
    let job_id = state
        .jobs
        .spawn("instance.rollback", &host, run(target, name, claim));
    Ok((StatusCode::ACCEPTED, Json(ActionResponse { job_id })))
}
