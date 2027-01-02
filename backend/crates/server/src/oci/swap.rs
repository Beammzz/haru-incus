//! Swapping two versions of a container: one takes the other's name, MACs and
//! place, and gets back the devices that only one can have, and the other is kept beside it. Everything can be undone.

use std::time::Duration;

use serde_json::{Map, Value};

use crate::oci::exclusive::{EXCLUSIVE, put_aside, saved};
use crate::oci::parking::{is_parked, own_limits, parked, with_limits};
use crate::oci::steps::{
    AUTOSTART, Change, NEW_FOR, PREVIOUS_OF, SUCCESSOR, Target, config_value, in_the_way,
    is_version, missing, uuid,
};

/// How long the swapped-in container must keep running, and how long Incus gets
/// to clean up after a start that failed.
pub const SETTLE: Duration = Duration::from_secs(5);

/// For a repair, on a version that may have to be the container: the MACs as a
/// JSON object of `volatile.<nic>.hwaddr` keys, and `true` if it is to run.
pub(super) const MACS: &str = "user.incusui.macs";
pub(super) const RUNNING: &str = "user.incusui.running";

/// What becomes of a version that doesn't shut down when it is asked to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StopBy {
    /// It is cut off after 30 s.
    OrForce,
    /// It gets this many seconds, and if it still runs then, the swap ends with
    /// nothing changed.
    CleanWithin(u32),
}

struct Step {
    change: Change,
    /// Made in this order.
    undo: Vec<Change>,
    /// It is a start: if it had to be made, it must still run a while later.
    settle: bool,
}

impl Step {
    fn new(change: Change, undo: Vec<Change>) -> Step {
        Step {
            change,
            undo,
            settle: false,
        }
    }
}

/// Set config keys on the instance of `record`, which is at `name`.
pub(crate) fn set_config(name: &str, record: &Value, config: Map<String, Value>) -> Change {
    set_both(name, record, config, Map::new())
}

/// [`set_config`], and put these devices in the place of its own ones.
pub(super) fn set_both(
    name: &str,
    record: &Value,
    config: Map<String, Value>,
    devices: Map<String, Value>,
) -> Change {
    Change::Set {
        name: name.to_owned(),
        uuid: uuid(record).to_owned(),
        config,
        devices,
    }
}

/// [`set_both`]; undone, the keys and devices are as in `record`.
fn set(
    name: &str,
    record: &Value,
    config: Map<String, Value>,
    devices: Map<String, Value>,
) -> Step {
    let keys = config.keys();
    let old = keys
        .map(|key| (key.clone(), config_value(record, key).into()))
        .collect();
    let names = devices.keys();
    let before = names
        .map(|name| (name.clone(), record["devices"][name].clone()))
        .collect();
    Step::new(
        set_both(name, record, config, devices),
        vec![set_both(name, record, old, before)],
    )
}

/// Rename a version of `of`.
pub(super) fn rename_version(from: &str, to: &str, of: &str) -> Change {
    Change::Rename {
        from: from.to_owned(),
        to: to.to_owned(),
        of: of.to_owned(),
    }
}

fn rename(from: &str, to: &str, of: &str) -> Step {
    Step::new(
        rename_version(from, to, of),
        vec![rename_version(to, from, of)],
    )
}

fn values<const N: usize>(config: [(&str, &str); N]) -> Map<String, Value> {
    config
        .map(|(k, v)| (k.to_owned(), v.into()))
        .into_iter()
        .collect()
}

/// The `volatile.<nic>.hwaddr` keys, but not `volatile.<nic>.last_state.hwaddr`,
/// which is the host's side.
pub(super) fn macs(record: &Value) -> Map<String, Value> {
    let config = record["config"].as_object().into_iter().flatten();
    config
        .filter(|(key, _)| {
            key.strip_prefix("volatile.")
                .and_then(|key| key.strip_suffix(".hwaddr"))
                .is_some_and(|nic| !nic.ends_with(".last_state"))
        })
        .map(|(key, mac)| (key.clone(), mac.clone()))
        .collect()
}

/// To take `macs` off an instance.
pub(super) fn without(macs: &Map<String, Value>) -> Map<String, Value> {
    macs.keys().map(|key| (key.clone(), "".into())).collect()
}

/// To make the version of `record` the container again: its own
/// `boot.autostart`, and no marks.
pub(super) fn unmarked(record: &Value) -> Map<String, Value> {
    values([
        ("boot.autostart", config_value(record, AUTOSTART)),
        (AUTOSTART, ""),
        (NEW_FOR, ""),
        (PREVIOUS_OF, ""),
        (SUCCESSOR, ""),
        (MACS, ""),
        (RUNNING, ""),
        (EXCLUSIVE, ""),
    ])
}

/// Give `name` to `incoming`, and `<name>-old` to the instance that has it now;
/// the last `<name>-old` is deleted, unless it is `incoming`. With `start`, the
/// new `name` must start and keep running, also if the current one is stopped.
/// On an error everything is as before (but a deleted `<name>-old` stays gone),
/// or the message says what isn't.
///
/// The hub may die at any point, so all that a repair needs is on the host: the
/// marks on `name` are the first thing made and the last undone, `incoming`
/// gets the same with the MACs, and is unmarked last. Only a clean stop comes
/// before: see [`Change::StopClean`].
pub async fn swap(target: &Target, name: &str, incoming: &str, start: bool) -> Result<(), String> {
    let current = target.read(name).await?.ok_or_else(|| missing(name))?;
    swap_from(target, name, &current, incoming, start, StopBy::OrForce).await
}

/// [`swap`] for a caller that has checked the record `current` of `name`: an
/// instance that took its place since is refused.
pub async fn swap_from(
    target: &Target,
    name: &str,
    current: &Value,
    incoming: &str,
    start: bool,
    stop_by: StopBy,
) -> Result<(), String> {
    let steps = plan(target, name, current, incoming, start).await?;
    if let StopBy::CleanWithin(seconds) = stop_by {
        stop_clean(target, name, current, seconds).await?;
    }
    for (i, step) in steps.iter().enumerate() {
        let made = match stop_by {
            StopBy::OrForce => make(target, &step.change).await,
            // Someone may have started it again.
            StopBy::CleanWithin(_) => target.ensure(&step.change).await,
        };
        let result = match made {
            Ok(true) if step.settle => keeps_running(target, &step.change).await,
            result => result.map(drop),
        };
        if let Err(why) = result {
            // The failed one too: it may have come halfway.
            let end = undo(target, name, &steps[..=i]).await;
            let end = end.unwrap_or_else(|| "the previous version is back".to_owned());
            return Err(format!("{why}; {end}"));
        }
    }
    Ok(())
}

/// Stop the instance of `current`, which isn't marked yet, without ever cutting
/// it off. If the hub dies now, it is stopped beside a leftover new version,
/// which the next swap deletes.
async fn stop_clean(
    target: &Target,
    name: &str,
    current: &Value,
    seconds: u32,
) -> Result<(), String> {
    let stop = Change::StopClean {
        name: name.to_owned(),
        uuid: uuid(current).to_owned(),
        seconds,
    };
    let Err(why) = target.ensure(&stop).await else {
        return Ok(());
    };
    match target.is_made(&stop).await {
        // At the last moment.
        Ok(true) => Ok(()),
        Ok(false) if why.contains("deadline exceeded") => Err(format!(
            "it didn't stop within {seconds} s; force stop it first"
        )),
        _ => Err(why),
    }
}

async fn plan(
    target: &Target,
    name: &str,
    current: &Value,
    incoming: &str,
    start: bool,
) -> Result<Vec<Step>, String> {
    let (old, new) = (format!("{name}-old"), format!("{name}-new"));
    let next = target
        .read(incoming)
        .await?
        .ok_or_else(|| missing(incoming))?;
    if !is_version(&next, name) {
        return Err(in_the_way(incoming));
    }
    let start_it = |record: &Value| Change::Start {
        name: name.to_owned(),
        uuid: uuid(record).to_owned(),
    };
    let stop_it = |force| Change::Stop {
        name: name.to_owned(),
        of: name.to_owned(),
        force,
    };
    let was_running = current["status"] == "Running";
    let macs = macs(current);
    let macs_json = Value::Object(macs.clone()).to_string();
    // Whether the container is to run, which isn't what an undo goes by: that
    // leaves the current version as it was.
    let for_a_repair = values([
        (MACS, &macs_json),
        (RUNNING, if start { "true" } else { "" }),
    ]);

    let mut steps = Vec::new();
    let mut marks = values([
        (PREVIOUS_OF, name),
        (SUCCESSOR, uuid(&next)),
        (AUTOSTART, config_value(current, "boot.autostart")),
        ("boot.autostart", "false"),
    ]);
    marks.extend(for_a_repair.clone());
    let mut mark = set(name, current, marks, Map::new());
    if was_running {
        // Once more: until it was unmarked, a reboot left it stopped.
        mark.undo.push(start_it(current));
    }
    steps.push(mark);
    if current["status"] != "Stopped" {
        let undo = was_running.then(|| start_it(current));
        steps.push(Step::new(stop_it(false), undo.into_iter().collect()));
    }

    // An instance doesn't start while another one, even stopped, has its MAC.
    let mut given_up = without(&macs);
    // Nor does the project have limits for both.
    let limits = if target.is_capped().await? {
        given_up.extend(parked(current));
        Some(own_limits(current))
    } else {
        // Parked while there was a cap.
        is_parked(&next).then(|| own_limits(&next))
    };
    // Nor can both have the same fixed address or block volume.
    let blocks = target.unshared_blocks(current).await?;
    let (aside, bare) = put_aside(current, &blocks);
    given_up.extend(aside);
    if !given_up.is_empty() {
        steps.push(set(name, current, given_up, bare));
    }
    // A kept version's own marks are from its last update.
    let mut arrival = for_a_repair;
    arrival.extend(macs);
    arrival.extend(limits.map(with_limits).unwrap_or_default());
    // Undone, the unmark must bring back these marks, not the ones before them.
    let mut arrived = next.clone();
    for (key, value) in &arrival {
        arrived["config"][key] = value.clone();
    }
    steps.push(set(incoming, &next, arrival, saved(&next)));

    let mut incoming = incoming;
    if incoming == old {
        if target.read(&new).await?.is_some() {
            return Err(in_the_way(&new));
        }
        steps.push(rename(&old, &new, name));
        incoming = &new;
    } else {
        let delete = Change::Delete {
            name: old.clone(),
            mark: PREVIOUS_OF,
            of: name.to_owned(),
        };
        steps.push(Step::new(delete, Vec::new()));
    }
    steps.push(rename(name, &old, name));
    steps.push(rename(incoming, name, name));

    if start {
        let mut step = Step::new(start_it(&next), vec![stop_it(true)]);
        step.settle = true;
        steps.push(step);
    }
    steps.push(set(name, &arrived, unmarked(&next), Map::new()));
    if start {
        // Once more: until it was unmarked, a reboot left it stopped. If it
        // crashed since the check, it does so again.
        let mut step = Step::new(start_it(&next), Vec::new());
        step.settle = true;
        steps.push(step);
    }
    Ok(steps)
}

/// Make `change`; a stop that fails is forced. Whether it had to be made.
pub(super) async fn make(target: &Target, change: &Change) -> Result<bool, String> {
    let result = target.ensure(change).await;
    match change {
        Change::Stop {
            name,
            of,
            force: false,
        } if result.is_err() => {
            let forced = Change::Stop {
                name: name.clone(),
                of: of.clone(),
                force: true,
            };
            target.ensure(&forced).await
        }
        _ => result,
    }
}

/// Whether what `start` started still runs a while later.
async fn keeps_running(target: &Target, start: &Change) -> Result<(), String> {
    tokio::time::sleep(target.state.swap_settle).await;
    if !target.is_made(start).await? {
        return Err("the new version stopped right after it started".into());
    }
    Ok(())
}

/// Undo `steps`, last one first. If that fails, give why and where the old
/// version is, for the job's message.
async fn undo(target: &Target, name: &str, steps: &[Step]) -> Option<String> {
    for (i, step) in steps.iter().enumerate().rev() {
        for undo in &step.undo {
            let Err(text) = target.ensure(undo).await else {
                continue;
            };
            let renamed = steps[..=i]
                .iter()
                .any(|s| matches!(&s.change, Change::Rename { from, .. } if from == name));
            let suffix = if renamed { "-old" } else { "" };
            return Some(format!(
                "going back failed: {text}. The old version is {name}{suffix}"
            ));
        }
    }
    None
}
