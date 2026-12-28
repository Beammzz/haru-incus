//! The part of an instance that can be edited, apart from what the hub keeps.

use std::collections::BTreeMap;

use serde_json::{Value, json};

/// The editable part of an instance: what it sets itself, not what its profiles
/// give. No `Debug` output of it belongs in a log, as it can hold passwords.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    pub description: String,
    pub ephemeral: bool,
    pub profiles: Vec<String>,
    pub config: BTreeMap<String, String>,
    pub devices: BTreeMap<String, BTreeMap<String, String>>,
}

/// Whether the config key belongs to Incus or the hub. It isn't shown, can't be
/// set, and a write keeps it.
pub fn hidden(key: &str) -> bool {
    ["volatile.", "image.", "user.incusui."]
        .iter()
        .any(|prefix| key.starts_with(prefix))
}

/// A config or device of Incus, where every value is a string.
pub(super) fn strings(map: &Value) -> impl Iterator<Item = (String, String)> {
    let map = map.as_object().into_iter().flatten();
    map.filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
}

impl Draft {
    /// From Incus's record of the instance.
    pub fn from_record(record: &Value) -> Draft {
        let devices = record["devices"].as_object().into_iter().flatten();
        let profiles = record["profiles"].as_array().into_iter().flatten();
        Draft {
            description: record["description"].as_str().unwrap_or_default().into(),
            ephemeral: record["ephemeral"].as_bool().unwrap_or_default(),
            profiles: profiles
                .filter_map(|name| name.as_str().map(str::to_owned))
                .collect(),
            config: strings(&record["config"])
                .filter(|(key, _)| !hidden(key))
                .collect(),
            devices: devices
                .map(|(name, device)| (name.clone(), strings(device).collect()))
                .collect(),
        }
    }

    /// The body of the `PUT` that writes it. What isn't editable is that of
    /// `record`, the version that was read.
    pub fn into_put(mut self, record: &Value) -> Value {
        self.keep_hidden(record);
        json!({
            "architecture": record["architecture"],
            "config": self.config,
            "description": self.description,
            "devices": self.devices,
            "ephemeral": self.ephemeral,
            "profiles": self.profiles,
            "stateful": record["stateful"],
        })
    }

    /// [`Draft::into_put`] for a profile, which has no more than these.
    pub fn into_profile_put(mut self, record: &Value) -> Value {
        self.keep_hidden(record);
        json!({
            "config": self.config,
            "description": self.description,
            "devices": self.devices,
        })
    }

    /// The hidden keys are those of `record`.
    fn keep_hidden(&mut self, record: &Value) {
        self.config.retain(|key, _| !hidden(key));
        let kept = strings(&record["config"]).filter(|(key, _)| hidden(key));
        self.config.extend(kept);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_draft_round_trip_keeps_hidden_keys() {
        let record = json!({
            "name": "web",
            "architecture": "x86_64",
            "stateful": true,
            "ephemeral": true,
            "description": "the web server",
            "profiles": ["default", "lan"],
            "config": {
                "volatile.eth0.hwaddr": "00:16:3e:00:00:01",
                "image.os": "Debian",
                "user.incusui.image": "docker:nginx",
                "limits.cpu": "2",
            },
            "devices": {"eth0": {"type": "nic", "network": "incusbr0"}},
            // What the profiles give isn't the instance's own.
            "expanded_config": {"limits.memory": "1GiB"},
            "expanded_devices": {"root": {"type": "disk", "path": "/"}},
        });

        let draft = Draft::from_record(&record);
        let own = [("limits.cpu".to_owned(), "2".to_owned())];
        assert_eq!(draft.config, own.into());
        assert_eq!(draft.devices.keys().collect::<Vec<_>>(), ["eth0"]);

        assert_eq!(
            draft.into_put(&record),
            json!({
                "architecture": "x86_64",
                "stateful": true,
                "ephemeral": true,
                "description": "the web server",
                "profiles": ["default", "lan"],
                "config": record["config"],
                "devices": record["devices"],
            })
        );
    }

    #[test]
    fn hidden_keys_of_the_write_are_the_records() {
        let record = json!({"config": {"volatile.uuid": "a", "user.note": "kept"}});
        let mut draft = Draft::from_record(&record);
        assert_eq!(draft.config.keys().collect::<Vec<_>>(), ["user.note"]);
        for key in ["volatile.uuid", "image.os", "user.incusui.image"] {
            assert!(hidden(key), "{key}");
            draft.config.insert(key.into(), "other".into());
        }
        assert_eq!(draft.into_put(&record)["config"], record["config"]);
    }
}
