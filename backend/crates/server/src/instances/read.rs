//! Reading instances with their state from a host's Incus.

use serde_json::Value;

use crate::agents::registry::Registry;
use crate::agents::rpc::TOO_LARGE;
use crate::incus::{self, IncusError};
use crate::instances::target::valid_instance_name;

const INSTANCES: &str = "/1.0/instances";

/// Every instance's record, with its `state`.
///
/// One request gives them all, but with every snapshot and cloud-init text too.
/// Where that is more than an agent passes on, they are read one by one.
pub async fn list(reg: &Registry, host: &str) -> Result<Value, IncusError> {
    match incus::get(reg, host, &format!("{INSTANCES}?recursion=2")).await {
        Err(e) if e.code == TOO_LARGE => {}
        result => return result,
    }
    let paths = incus::get(reg, host, INSTANCES).await?;
    let mut records = Vec::new();
    for path in paths.as_array().into_iter().flatten() {
        let name = path
            .as_str()
            .and_then(|path| path.strip_prefix(INSTANCES)?.strip_prefix('/'))
            .filter(|name| valid_instance_name(name));
        let Some(name) = name else { continue };
        match without_snapshots(reg, host, name).await {
            Ok(record) => records.push(record),
            // Deleted since the list was read.
            Err(e) if e.http == Some(404) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(Value::Array(records))
}

/// The record of the instance `name`, with its `state`.
pub async fn one(reg: &Registry, host: &str, name: &str) -> Result<Value, IncusError> {
    match incus::get(reg, host, &format!("{INSTANCES}/{name}?recursion=1")).await {
        Err(e) if e.code == TOO_LARGE => without_snapshots(reg, host, name).await,
        result => result,
    }
}

async fn without_snapshots(reg: &Registry, host: &str, name: &str) -> Result<Value, IncusError> {
    let path = format!("{INSTANCES}/{name}");
    let mut record = incus::get(reg, host, &path).await?;
    let state = incus::get(reg, host, &format!("{path}/state")).await?;
    if let Some(record) = record.as_object_mut() {
        record.insert("state".to_owned(), state);
    }
    Ok(record)
}
