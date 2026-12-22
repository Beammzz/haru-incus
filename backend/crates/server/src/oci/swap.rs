//! Swapping two versions of a container: one takes the other's name, MACs and
//! place, and the other is kept beside it. Everything can be undone.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value};

use crate::app::AppState;
use crate::error::ApiError;
use crate::oci::steps::{Change, NEW_FOR, PREVIOUS_OF, Target, config_value, in_the_way};

/// How long the swapped-in container must keep running.
pub const SETTLE: Duration = Duration::from_secs(5);

/// The kept version's own `boot.autostart`, while that is off.
const AUTOSTART: &str = "user.incusui.autostart";

/// The right to swap one instance, until it is dropped.
pub struct Claim {
    swapping: Arc<Mutex<HashSet<(String, String)>>>,
    instance: (String, String),
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.swapping.lock().unwrap().remove(&self.instance);
    }
}

/// `409 conflict` while someone else has the claim.
pub fn claim(state: &AppState, host: &str, name: &str) -> Result<Claim, ApiError> {
    let instance = (host.to_owned(), name.to_owned());
    if !state.swapping.lock().unwrap().insert(instance.clone()) {
        return Err(ApiError::UPDATE_RUNNING);
    }
    Ok(Claim {
        swapping: state.swapping.clone(),
        instance,
    })
}

struct Step {
    change: Change,
    undo: Option<Change>,
}

/// Set config keys on the instance `name`; undone, they are as in `record`.
fn set(name: &str, record: &Value, config: Map<String, Value>) -> Step {
    let old = config
        .keys()
        .map(|key| (key.clone(), config_value(record, key).into()))
        .collect();
    let change = |config| Change::Set {
        name: name.to_owned(),
        config,
    };
    Step {
        change: change(config),
        undo: Some(change(old)),
    }
}

/// Rename a version of `of`.
fn rename(from: &str, to: &str, of: &str) -> Step {
    let change = |from: &str, to: &str| Change::Rename {
        from: from.to_owned(),
        to: to.to_owned(),
        of: of.to_owned(),
    };
    Step {
        change: change(from, to),
        undo: Some(change(to, from)),
    }
}

fn values<const N: usize>(config: [(&str, &str); N]) -> Map<String, Value> {
    config
        .map(|(k, v)| (k.to_owned(), v.into()))
        .into_iter()
        .collect()
}

/// The `volatile.<nic>.hwaddr` keys, but not `volatile.<nic>.last_state.hwaddr`,
/// which is the host's side.
fn macs(record: &Value) -> Map<String, Value> {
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

/// Give `name` to `incoming`, and `<name>-old` to the instance that has it now;
/// the last `<name>-old` is deleted, unless it is `incoming`. With `start`, the
/// new `name` must start and keep running. On an error everything is as before
/// (but a deleted `<name>-old` stays gone), or the message says what isn't.
///
/// The marks tell where a swap was cut short: `name` is marked before anything
/// that can't be seen from outside changes, and `incoming` is unmarked last.
pub async fn swap(target: &Target, name: &str, incoming: &str, start: bool) -> Result<(), String> {
    let steps = plan(target, name, incoming, start).await?;
    for (i, step) in steps.iter().enumerate() {
        if let Err(why) = make(target, &step.change).await {
            // The failed one too: it may have come halfway.
            return Err(undo(target, name, &steps[..=i], &why).await);
        }
    }
    if start && let Err(why) = keeps_running(target, name).await {
        return Err(undo(target, name, &steps, &why).await);
    }
    Ok(())
}

async fn plan(
    target: &Target,
    name: &str,
    incoming: &str,
    start: bool,
) -> Result<Vec<Step>, String> {
    let (old, new) = (format!("{name}-old"), format!("{name}-new"));
    let missing = |name: &str| format!("there is no {name}");
    let current = target.read(name).await?.ok_or_else(|| missing(name))?;
    let next = target
        .read(incoming)
        .await?
        .ok_or_else(|| missing(incoming))?;
    let start_it = || Change::Start {
        name: name.to_owned(),
    };
    let stop_it = |force| Change::Stop {
        name: name.to_owned(),
        force,
    };

    let mut steps = Vec::new();
    if current["status"] != "Stopped" {
        steps.push(Step {
            change: stop_it(false),
            undo: (current["status"] == "Running").then(start_it),
        });
    }
    let autostart = config_value(&current, "boot.autostart");
    let marks = [
        (PREVIOUS_OF, name),
        (AUTOSTART, autostart),
        ("boot.autostart", "false"),
    ];
    steps.push(set(name, &current, values(marks)));

    // An instance doesn't start while another one, even stopped, has its MAC.
    let macs = macs(&current);
    if !macs.is_empty() {
        let none = macs.keys().map(|key| (key.clone(), "".into())).collect();
        steps.push(set(name, &current, none));
        steps.push(set(incoming, &next, macs));
    }

    let mut incoming = incoming;
    if incoming == old {
        if target.read(&new).await?.is_some() {
            return Err(in_the_way(&new));
        }
        steps.push(rename(&old, &new, name));
        incoming = &new;
    } else {
        steps.push(Step {
            change: Change::Delete {
                name: old.clone(),
                mark: PREVIOUS_OF,
                of: name.to_owned(),
            },
            undo: None,
        });
    }
    steps.push(rename(name, &old, name));
    steps.push(rename(incoming, name, name));

    let mut unmarked = values([(NEW_FOR, ""), (PREVIOUS_OF, ""), (AUTOSTART, "")]);
    // A kept version has its autostart off; it may have had none of its own.
    if !config_value(&next, PREVIOUS_OF).is_empty() {
        let own = config_value(&next, AUTOSTART);
        unmarked.insert("boot.autostart".into(), own.into());
    }
    steps.push(set(name, &next, unmarked));
    if start {
        steps.push(Step {
            change: start_it(),
            undo: Some(stop_it(true)),
        });
    }
    Ok(steps)
}

async fn make(target: &Target, change: &Change) -> Result<(), String> {
    let result = target.ensure(change).await;
    match change {
        Change::Stop { name, force: false } if result.is_err() => {
            let forced = Change::Stop {
                name: name.clone(),
                force: true,
            };
            target.ensure(&forced).await
        }
        _ => result,
    }
}

async fn keeps_running(target: &Target, name: &str) -> Result<(), String> {
    tokio::time::sleep(target.state.swap_settle).await;
    let record = target.read(name).await?;
    if record.is_none_or(|r| r["status"] != "Running") {
        return Err("the new version stopped right after it started".into());
    }
    Ok(())
}

/// Undo `steps`, last one first, and give the message for the job.
async fn undo(target: &Target, name: &str, steps: &[Step], why: &str) -> String {
    for (i, step) in steps.iter().enumerate().rev() {
        if let Some(undo) = &step.undo
            && let Err(text) = target.ensure(undo).await
        {
            let renamed = steps[..=i]
                .iter()
                .any(|s| matches!(&s.change, Change::Rename { from, .. } if from == name));
            let suffix = if renamed { "-old" } else { "" };
            return format!("{why}; going back failed: {text}. The old version is {name}{suffix}");
        }
    }
    format!("{why}; the previous version is back")
}
