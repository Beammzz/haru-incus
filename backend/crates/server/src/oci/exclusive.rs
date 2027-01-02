//! Devices that only one of two versions can have.
//!
//! Incus refuses a second instance with the same fixed address or MAC on a
//! network card, or with the same block volume, even if one of the two is
//! stopped. So the version that isn't in use goes without: what it had is on it
//! in [`EXCLUSIVE`].

use serde_json::{Map, Value, json};

use crate::oci::steps::config_value;

/// On a version that goes without some of its devices: those as they were, as
/// a JSON object by name.
pub const EXCLUSIVE: &str = "user.incusui.exclusive";

/// The keys of a network card that two instances can't both have.
const CLASHING: [&str; 10] = [
    "hwaddr",
    "host_name",
    "ipv4.address",
    "ipv6.address",
    "ipv4.routes",
    "ipv6.routes",
    "ipv4.routes.external",
    "ipv6.routes.external",
    "ipv4.address.external",
    "ipv6.address.external",
];

/// Take off a network card what two instances can't both have.
pub fn unclash(device: &mut Value) {
    if device["type"] != "nic" {
        return;
    }
    if let Some(card) = device.as_object_mut() {
        for family in ["ipv4", "ipv6"] {
            // A gateway goes with its CIDR address: Incus can't start the
            // instance with one of the two.
            let address = card.get(&format!("{family}.address"));
            let gateway = format!("{family}.gateway");
            if address
                .and_then(Value::as_str)
                .is_some_and(|a| a.contains('/'))
                && card.get(&gateway).is_some_and(|value| value != "none")
            {
                card.remove(&gateway);
            }
        }
        // `none` is no address: it keeps the card without one.
        card.retain(|key, value| !CLASHING.contains(&key.as_str()) || value == "none");
    }
}

/// What takes a device's place where an instance is to have none of that name,
/// not a profile's either.
pub fn mask() -> Value {
    json!({"type": "none"})
}

/// The instance's own network cards that have something of [`CLASHING`], and its
/// own devices named in `blocks`.
pub fn exclusive(record: &Value, blocks: &[String]) -> Map<String, Value> {
    let own = record["devices"].as_object().into_iter().flatten();
    own.filter(|(name, device)| {
        let mut bare = (*device).clone();
        unclash(&mut bare);
        bare != **device || blocks.contains(name)
    })
    .map(|(name, device)| (name.clone(), device.clone()))
    .collect()
}

/// What an instance has in place of these [`exclusive`] devices.
pub fn stripped(devices: &Map<String, Value>) -> Map<String, Value> {
    let bare = |device: &Value| {
        if device["type"] != "nic" {
            return mask();
        }
        let mut card = device.clone();
        unclash(&mut card);
        card
    };
    let all = devices.iter();
    all.map(|(name, device)| (name.clone(), bare(device)))
        .collect()
}

/// The devices that this version went without, as they were.
pub fn saved(record: &Value) -> Map<String, Value> {
    serde_json::from_str(config_value(record, EXCLUSIVE)).unwrap_or_default()
}

/// The config and the devices with which it goes without them; both empty if it
/// has nothing that only one can have.
pub fn put_aside(record: &Value, blocks: &[String]) -> (Map<String, Value>, Map<String, Value>) {
    let now = exclusive(record, blocks);
    if now.is_empty() {
        return Default::default();
    }
    let bare = stripped(&now);
    let mut all = saved(record);
    all.extend(now);
    let mark = (EXCLUSIVE.to_owned(), Value::Object(all).to_string().into());
    (Map::from_iter([mark]), bare)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(devices: Value) -> Value {
        json!({"config": {}, "devices": devices, "expanded_devices": {
            "eth9": {"type": "nic", "hwaddr": "00:16:3e:00:00:09"},
        }})
    }

    #[test]
    fn what_is_put_aside_comes_back() {
        let card = json!({
            "type": "nic", "network": "incusbr0", "ipv4.address": "192.0.2.50",
            "ipv6.address": "none", "hwaddr": "00:16:3e:00:00:01",
        });
        let disk = json!({"type": "disk", "pool": "default", "source": "data"});
        let before = record(json!({
            "eth0": card, "data": disk, "logs": disk,
            "port": {"type": "proxy", "listen": "tcp:0.0.0.0:80"},
        }));
        let (mark, bare) = put_aside(&before, &["data".into()]);
        let want = json!({
            "eth0": {"type": "nic", "network": "incusbr0", "ipv6.address": "none"},
            "data": {"type": "none"},
        });
        assert_eq!(Value::Object(bare.clone()), want);

        let mut after = before.clone();
        after["config"] = mark.into();
        after["devices"]["eth0"] = bare["eth0"].clone();
        after["devices"]["data"] = bare["data"].clone();
        let back = Value::Object(saved(&after));
        assert_eq!(back, json!({"eth0": card, "data": disk}));
        // It has nothing left to put aside, and keeps what it has.
        assert_eq!(put_aside(&after, &[]), Default::default());
    }

    #[test]
    fn what_both_can_have_stays() {
        let before = record(json!({
            "eth0": {"type": "nic", "network": "incusbr0", "ipv4.address": "none"},
            "data": {"type": "disk", "pool": "default", "source": "data"},
        }));
        assert_eq!(exclusive(&before, &[]), Map::new());
        assert_eq!(saved(&before), Map::new());
    }
}
