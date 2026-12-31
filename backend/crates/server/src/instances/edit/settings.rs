//! The changes the settings forms make to a [`Draft`].

use std::collections::BTreeMap;

use serde::Deserialize;
use utoipa::ToSchema;

use crate::cloud_init;
use crate::instances::edit::draft::Draft;
use crate::oci::create::{has_control, valid_env_key};

const USER_DATA: &str = "cloud-init.user-data";
const NETWORK_CONFIG: &str = "cloud-init.network-config";
const ENVIRONMENT: &str = "environment.";

/// The config keys that have a form, besides `environment.*`. Memory and CPUs
/// of an instance are changed with the limits.
const KEYS: [&str; 13] = [
    "boot.autostart",
    "boot.autostart.priority",
    "boot.autostart.delay",
    "security.nesting",
    "security.privileged",
    "security.protection.delete",
    "security.secureboot",
    "snapshots.schedule",
    "snapshots.schedule.stopped",
    "snapshots.expiry",
    "snapshots.pattern",
    USER_DATA,
    NETWORK_CONFIG,
];

/// What the form of a profile has besides: it has no limits of its own to
/// change them with.
const LIMITS: [&str; 2] = ["limits.cpu", "limits.memory"];

/// What the settings forms change. What is left out stays as it is. No `Debug`
/// output, as `set` can hold passwords.
#[derive(Deserialize, ToSchema)]
pub struct Settings {
    #[schema(nullable = false)]
    pub description: Option<String>,
    /// All of them, in order.
    #[schema(nullable = false)]
    pub profiles: Option<Vec<String>>,
    /// Config keys and their new values: `boot.autostart` with its `.priority`
    /// and `.delay`, `security.nesting`, `.privileged`, `.protection.delete`
    /// and `.secureboot`, `snapshots.schedule`, `.schedule.stopped`, `.expiry`
    /// and `.pattern`, `cloud-init.user-data` and `.network-config`, and
    /// `environment.*`.
    #[serde(default)]
    pub set: BTreeMap<String, String>,
    /// Keys of the same list to take away.
    #[serde(default)]
    pub unset: Vec<String>,
}

fn has_form(key: &str, more: &[&str]) -> bool {
    KEYS.contains(&key)
        || more.contains(&key)
        || key
            .strip_prefix(ENVIRONMENT)
            .is_some_and(|name| !name.is_empty())
}

/// The message for a key without a form. It can be a value typed into the name,
/// or `name=value`, so only what can be a key's name is quoted.
fn no_form(key: &str) -> String {
    let name = key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    let key = if name { key } else { "one of the keys" };
    format!("{key}: can't be changed here")
}

/// The message never quotes the value.
fn check_value(key: &str, value: &str) -> Result<(), String> {
    let checked = match key {
        USER_DATA => cloud_init::check(value),
        NETWORK_CONFIG => cloud_init::check_network(value),
        _ => {
            let name = key.strip_prefix(ENVIRONMENT);
            if name.is_some_and(|name| !valid_env_key(name)) {
                // Not quoted: a value may have been typed into the name.
                return Err("environment: not a variable name".into());
            }
            // Incus writes these line by line into the container's LXC config.
            if has_control(value, true) {
                Err("has control characters".into())
            } else {
                Ok(())
            }
        }
    };
    checked.map_err(|e| format!("{key}: {e}"))
}

/// Make the changes, or, if one of them is refused, none. The message is fit for
/// the user.
pub fn apply_settings(draft: &mut Draft, settings: &Settings) -> Result<(), String> {
    apply(draft, settings, &[])
}

/// [`apply_settings`] to a profile, which has no profiles and takes the limits.
pub fn apply_profile_settings(draft: &mut Draft, settings: &Settings) -> Result<(), String> {
    if settings.profiles.is_some() {
        return Err("profiles: a profile has none".into());
    }
    apply(draft, settings, &LIMITS)
}

/// The changes, where `more` keys have a form too.
fn apply(draft: &mut Draft, settings: &Settings, more: &[&str]) -> Result<(), String> {
    let mut keys = settings.set.keys().chain(&settings.unset);
    if let Some(key) = keys.find(|key| !has_form(key, more)) {
        return Err(no_form(key));
    }
    for (key, value) in &settings.set {
        check_value(key, value)?;
    }
    if let Some(description) = &settings.description {
        draft.description.clone_from(description);
    }
    if let Some(profiles) = &settings.profiles {
        draft.profiles.clone_from(profiles);
    }
    for key in &settings.unset {
        draft.config.remove(key);
    }
    draft.config.extend(settings.set.clone());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::instances::edit::draft::Draft;

    fn map(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        let entries = entries.iter();
        entries
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn settings(set: &[(&str, &str)], unset: &[&str]) -> Settings {
        Settings {
            description: None,
            profiles: None,
            set: map(set),
            unset: unset.iter().map(|key| (*key).to_owned()).collect(),
        }
    }

    #[test]
    fn only_listed_keys() {
        let listed = [
            ("boot.autostart", "true"),
            ("boot.autostart.priority", "10"),
            ("boot.autostart.delay", "5"),
            ("security.nesting", "true"),
            ("security.privileged", "false"),
            ("security.protection.delete", "true"),
            ("security.secureboot", "false"),
            ("snapshots.schedule", "@daily"),
            ("snapshots.schedule.stopped", "false"),
            ("snapshots.expiry", "7d"),
            ("snapshots.pattern", "snap%d"),
            ("cloud-init.user-data", "#cloud-config\n"),
            ("cloud-init.network-config", "version: 2\n"),
            ("environment.TZ", "Etc/UTC"),
        ];
        let mut draft = Draft::default();
        assert_eq!(apply_settings(&mut draft, &settings(&listed, &[])), Ok(()));
        assert_eq!(draft.config, map(&listed));

        let keys: Vec<&str> = listed.iter().map(|(key, _)| *key).collect();
        assert_eq!(apply_settings(&mut draft, &settings(&[], &keys)), Ok(()));
        assert_eq!(draft.config, map(&[]));

        for key in [
            "raw.lxc",
            "limits.memory",
            "limits.cpu",
            "volatile.uuid",
            "environment.",
        ] {
            let mut draft = Draft {
                config: map(&[(key, "1")]),
                ..Draft::default()
            };
            let before = draft.clone();
            // Nothing of a refused change is made.
            for change in [
                settings(&[("boot.autostart", "true"), (key, "2")], &[]),
                settings(&[("boot.autostart", "true")], &[key]),
            ] {
                let why = apply_settings(&mut draft, &change).unwrap_err();
                assert!(why.contains(key), "{key}: {why}");
                assert_eq!(draft, before, "{key}");
            }
        }
    }

    #[test]
    fn a_profile_takes_the_limits_and_no_profiles() {
        let limits = [("limits.cpu", "2"), ("limits.memory", "1GiB")];
        let mut draft = Draft::default();
        let change = settings(&limits, &[]);
        assert_eq!(apply_profile_settings(&mut draft, &change), Ok(()));
        assert_eq!(draft.config, map(&limits));

        let change = Settings {
            profiles: Some(Vec::new()),
            ..settings(&[], &["limits.cpu"])
        };
        let why = "profiles: a profile has none".to_owned();
        assert_eq!(apply_profile_settings(&mut draft, &change), Err(why));
        assert_eq!(draft.config, map(&limits));
    }

    #[test]
    fn description_and_profiles_change_only_when_given() {
        let mut draft = Draft {
            description: "old".into(),
            profiles: vec!["default".into()],
            ..Draft::default()
        };
        let before = draft.clone();
        assert_eq!(apply_settings(&mut draft, &settings(&[], &[])), Ok(()));
        assert_eq!(draft, before);

        let change = Settings {
            description: Some(String::new()),
            profiles: Some(vec!["lan".into(), "default".into()]),
            ..settings(&[], &[])
        };
        assert_eq!(apply_settings(&mut draft, &change), Ok(()));
        assert_eq!(draft.description, "");
        assert_eq!(draft.profiles, ["lan", "default"]);
    }

    /// A value typed into the name, or a whole `name=value`, is not echoed.
    #[test]
    fn a_refused_key_that_is_no_key_name_is_not_quoted() {
        for key in [
            "TZ=hunter2",
            "Environment.A=hunter2",
            "Environment.A: hunter2",
            "A hunter2",
            "A\nhunter2",
        ] {
            let mut draft = Draft::default();
            for change in [settings(&[(key, "x")], &[]), settings(&[], &[key])] {
                let why = apply_settings(&mut draft, &change).unwrap_err();
                assert!(!why.contains("hunter2"), "{why}");
                assert!(why.contains("can't be changed here"), "{why}");
                assert_eq!(draft, Draft::default());
            }
        }
    }

    #[test]
    fn env_that_would_add_lines_is_refused() {
        let mut draft = Draft::default();
        for (key, value) in [
            ("environment.A", "x\nlxc.hook.start = hunter2"),
            ("environment.A\nlxc.hook.start=hunter2", "x"),
            ("environment.A=hunter2", "x"),
            ("boot.autostart", "true\nhunter2"),
        ] {
            let change = settings(&[(key, value)], &[]);
            let why = apply_settings(&mut draft, &change).unwrap_err();
            assert!(!why.contains("hunter2"), "{why}");
            assert_eq!(draft, Draft::default());
        }
        // A tab is no line break.
        let change = settings(&[("environment.A", "a\tb")], &[]);
        assert_eq!(apply_settings(&mut draft, &change), Ok(()));
    }

    #[test]
    fn bad_cloud_init_is_refused_without_quoting_it() {
        for (key, text) in [
            ("cloud-init.user-data", "password: hunter2"),
            ("cloud-init.user-data", "#cloud-config\npassword: \"hunter2"),
            ("cloud-init.network-config", "password: \"hunter2"),
            ("cloud-init.network-config", "- hunter2"),
        ] {
            let mut draft = Draft::default();
            let change = settings(&[(key, text)], &[]);
            let why = apply_settings(&mut draft, &change).unwrap_err();
            assert!(why.starts_with(key), "{why}");
            assert!(!why.contains("hunter2"), "{why}");
            assert_eq!(draft, Draft::default());
        }
        // The check is that of create.
        let mut draft = Draft::default();
        let change = settings(&[("cloud-init.user-data", "packages: [git]")], &[]);
        let why = crate::cloud_init::check("packages: [git]").unwrap_err();
        assert_eq!(
            apply_settings(&mut draft, &change),
            Err(format!("cloud-init.user-data: {why}"))
        );
    }

    #[test]
    fn settings_are_read_from_json() {
        let settings: Settings = serde_json::from_str(r#"{"description": "web"}"#).unwrap();
        assert_eq!(settings.description.as_deref(), Some("web"));
        assert!(settings.profiles.is_none());
        assert!(settings.set.is_empty() && settings.unset.is_empty());
    }
}
