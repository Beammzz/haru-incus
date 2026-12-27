//! Versions that aren't in use, in a project with a cap on memory or CPUs.
//!
//! Incus adds up the limits of all instances of the project, stopped ones too.
//! So such a version is parked: it has the least that Incus takes, and what it
//! had is on it in [`LIMITS`].

use serde_json::{Map, Value};

use crate::oci::steps::config_value;

/// On a parked version: its own limits, as a JSON object of config keys. An
/// empty value is one it doesn't have.
pub const LIMITS: &str = "user.incusui.limits";

pub const MEMORY: &str = "limits.memory";
pub const CPU: &str = "limits.cpu";

/// The least that Incus takes. The memory is a byte, so that parked versions
/// fit in [`SPARE`].
const LEAST: [(&str, &str); 2] = [(MEMORY, "1"), (CPU, "1")];

/// Bytes that the hub adds to a cap on memory for parked versions: else none
/// fits once all of it is given out. Less than any limit it shows.
pub const SPARE: u64 = 64 * 1024;

/// The limits of its own that the instance has, or had before it was parked.
pub fn own_limits(record: &Value) -> Map<String, Value> {
    if let Ok(own) = serde_json::from_str(config_value(record, LIMITS)) {
        return own;
    }
    LEAST
        .iter()
        .map(|(key, _)| ((*key).to_owned(), config_value(record, key).into()))
        .collect()
}

/// The config that parks it; empty if it is.
pub fn parked(record: &Value) -> Map<String, Value> {
    if is_parked(record) {
        return Map::new();
    }
    let own = Value::Object(own_limits(record)).to_string();
    let least = LEAST.iter().copied();
    least
        .chain([(LIMITS, own.as_str())])
        .map(|(key, value)| (key.to_owned(), value.into()))
        .collect()
}

pub fn is_parked(record: &Value) -> bool {
    !config_value(record, LIMITS).is_empty()
}

/// The config that gives an instance these limits and takes the mark off.
pub fn with_limits(mut limits: Map<String, Value>) -> Map<String, Value> {
    limits.insert(LIMITS.to_owned(), "".into());
    limits
}

/// Whether the project of this record has a cap that parking is for.
pub fn is_capped(project: &Value) -> bool {
    [MEMORY, CPU]
        .iter()
        .any(|key| !config_value(project, key).is_empty())
}
