//! What an API key may do, and when a change needs a fresh TOTP code. No I/O.

use std::collections::BTreeSet;

use crate::projects::DEFAULT;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

/// How long `host_shell` lasts once turned on, on the hub's clock.
pub const HOST_SHELL_SECS: i64 = 3600;

/// Each area of the hub that an API key can be granted access to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    Hosts,
    Instances,
    Settings,
    Logs,
    SystemLogs,
    Snippets,
    Updates,
    Delete,
    Shell,
    HostShell,
}

impl Area {
    /// Human-readable title from `spec-api-keys.md`, used in `key_forbidden` messages.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Hosts => "Hosts and status",
            Self::Instances => "Containers and VMs",
            Self::Settings => "Container settings",
            Self::Logs => "Container logs",
            Self::SystemLogs => "System logs",
            Self::Snippets => "Cloud-init snippets",
            Self::Updates => "Host updates and reboot",
            Self::Delete => "Delete and restore",
            Self::Shell => "Container shell and files",
            Self::HostShell => "Host shell and files",
        }
    }

    /// True for on/off areas (`delete`, `shell`, `host_shell`).
    pub const fn is_toggle(self) -> bool {
        matches!(self, Self::Delete | Self::Shell | Self::HostShell)
    }

    /// Machine-readable name (`snake_case`, matching serde and `spec-api-keys.md`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hosts => "hosts",
            Self::Instances => "instances",
            Self::Settings => "settings",
            Self::Logs => "logs",
            Self::SystemLogs => "system_logs",
            Self::Snippets => "snippets",
            Self::Updates => "updates",
            Self::Delete => "delete",
            Self::Shell => "shell",
            Self::HostShell => "host_shell",
        }
    }
}

/// Access level for an area that has none, read, and write.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    #[default]
    None,
    Read,
    Write,
}

/// Access level for a read-only area.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum ReadLevel {
    #[default]
    None,
    Read,
}

impl From<ReadLevel> for Level {
    fn from(value: ReadLevel) -> Self {
        match value {
            ReadLevel::None => Self::None,
            ReadLevel::Read => Self::Read,
        }
    }
}

/// Permissions stored on an API key (all start at none/off).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Permissions {
    pub hosts: ReadLevel,
    pub instances: Level,
    pub settings: ReadLevel,
    pub logs: ReadLevel,
    pub system_logs: ReadLevel,
    pub snippets: Level,
    pub updates: Level,
    pub delete: bool,
    pub shell: bool,
}

impl Permissions {
    /// Parse stored JSON from `api_keys.permissions`, failing closed on
    /// unknown areas, unknown levels, or malformed input.
    pub fn from_stored(json: &str) -> Permissions {
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(json) else {
            return Permissions::default();
        };
        let level = |key: &str| match map.get(key).and_then(Value::as_str) {
            Some("read") => Level::Read,
            Some("write") => Level::Write,
            _ => Level::None,
        };
        let read = |key: &str| match map.get(key).and_then(Value::as_str) {
            Some("read") => ReadLevel::Read,
            _ => ReadLevel::None,
        };
        let flag = |key: &str| map.get(key).and_then(Value::as_bool).unwrap_or(false);
        Permissions {
            hosts: read("hosts"),
            instances: level("instances"),
            settings: read("settings"),
            logs: read("logs"),
            system_logs: read("system_logs"),
            snippets: level("snippets"),
            updates: level("updates"),
            delete: flag("delete"),
            shell: flag("shell"),
        }
    }
}

/// Which hosts an API key can reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyHosts {
    All,
    Only(BTreeSet<String>),
}

impl KeyHosts {
    pub fn sees(&self, host: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only(hosts) => hosts.contains(host),
        }
    }

    /// True if every host covered by `other` is also covered by `self`.
    pub fn covers(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::All, _) => true,
            (Self::Only(_), Self::All) => false,
            (Self::Only(a), Self::Only(b)) => b.is_subset(a),
        }
    }
}

/// The hub's view of an API key, read fresh from the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyGrant {
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    pub expires_at: i64,
    pub hosts: KeyHosts,
    pub permissions: Permissions,
    pub host_shell_until: Option<i64>,
}

impl KeyGrant {
    /// Enabled and not past `expires_at`.
    pub fn live(&self, now: i64) -> bool {
        self.enabled && now < self.expires_at
    }

    /// Whether `host` is in this key's host scope.
    pub fn sees(&self, host: &str) -> bool {
        self.hosts.sees(host)
    }

    /// Whether it may see the instances of `project` on `host`: every key stays
    /// in `default`.
    pub fn sees_instance(&self, host: &str, project: &str) -> bool {
        project == DEFAULT && self.sees(host)
    }

    /// Whether `host_shell` is currently within its 1-hour window.
    /// More than `HOST_SHELL_SECS` left (e.g. hub clock set back) counts as off.
    pub fn host_shell_active(&self, now: i64) -> bool {
        self.host_shell_until
            .and_then(|until| until.checked_sub(now))
            .is_some_and(|left| left > 0 && left <= HOST_SHELL_SECS)
    }

    /// Whether this key is allowed `area` at `level` (or higher) at `now`.
    /// On/off areas (`Delete`, `Shell`, `HostShell`) treat `Level::Write` as "on".
    pub fn may(&self, area: Area, level: Level, now: i64) -> bool {
        if !self.live(now) {
            return false;
        }
        let granted = match area {
            Area::Hosts => Level::from(self.permissions.hosts),
            Area::Instances => self.permissions.instances,
            Area::Settings => Level::from(self.permissions.settings),
            Area::Logs => Level::from(self.permissions.logs),
            Area::SystemLogs => Level::from(self.permissions.system_logs),
            Area::Snippets => self.permissions.snippets,
            Area::Updates => self.permissions.updates,
            Area::Delete => on_off(self.permissions.delete),
            Area::Shell => on_off(self.permissions.shell),
            Area::HostShell => on_off(self.host_shell_active(now)),
        };
        granted >= level
    }
}

fn on_off(on: bool) -> Level {
    if on { Level::Write } else { Level::None }
}

/// Whether changing a key from `before` to `after` at `now` needs a fresh TOTP code.
///
/// For each risky area (`updates: write`, `delete`, `shell`, `host_shell`) on in a
/// live `after`, returns `true` unless `before` was live, had that area on, covered
/// every host of `after`, and ended no earlier (`host_shell`: no earlier effective
/// end time).
pub fn needs_fresh(before: &KeyGrant, after: &KeyGrant, now: i64) -> bool {
    if !after.live(now) {
        return false;
    }
    let before_live = before.live(now);
    let covers_hosts = before.hosts.covers(&after.hosts);
    let expires_ok = before.expires_at >= after.expires_at;

    let risky = [
        (
            before.permissions.updates == Level::Write,
            after.permissions.updates == Level::Write,
        ),
        (before.permissions.delete, after.permissions.delete),
        (before.permissions.shell, after.permissions.shell),
    ];
    for (had, wants) in risky {
        if wants && !(before_live && had && covers_hosts && expires_ok) {
            return true;
        }
    }

    if after.host_shell_active(now) {
        let had = before.host_shell_active(now);
        let until_ok = match (before.host_shell_until, after.host_shell_until) {
            (Some(b), Some(a)) => before.expires_at.min(b) >= after.expires_at.min(a),
            _ => false,
        };
        if !(before_live && had && covers_hosts && until_ok) {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const NOW: i64 = 1_700_000_000;
    const DAY: i64 = 86_400;

    fn hosts(names: &[&str]) -> KeyHosts {
        KeyHosts::Only(names.iter().map(|s| (*s).to_owned()).collect())
    }

    fn base_grant() -> KeyGrant {
        KeyGrant {
            id: 1,
            name: "agent".to_owned(),
            enabled: true,
            expires_at: NOW + 30 * DAY,
            hosts: hosts(&["a"]),
            permissions: Permissions {
                updates: Level::Write,
                ..Permissions::default()
            },
            host_shell_until: None,
        }
    }

    #[test]
    fn write_includes_read() {
        let mut g = base_grant();
        g.permissions = Permissions {
            instances: Level::Write,
            ..Permissions::default()
        };
        assert!(g.may(Area::Instances, Level::Read, NOW));
        assert!(g.may(Area::Instances, Level::Write, NOW));

        g.permissions.instances = Level::Read;
        assert!(g.may(Area::Instances, Level::Read, NOW));
        assert!(!g.may(Area::Instances, Level::Write, NOW));

        g.permissions.instances = Level::None;
        assert!(!g.may(Area::Instances, Level::Read, NOW));
        assert!(!g.may(Area::Instances, Level::Write, NOW));
    }

    #[test]
    fn stored_json_fails_closed() {
        let p = Permissions::from_stored(r#"{"instances":"admin","logs":"read","new":"write"}"#);
        assert_eq!(p.instances, Level::None);
        assert_eq!(p.logs, ReadLevel::Read);
        assert_eq!(p.hosts, ReadLevel::None);
        assert_eq!(p.settings, ReadLevel::None);
        assert_eq!(p.system_logs, ReadLevel::None);
        assert_eq!(p.snippets, Level::None);
        assert_eq!(p.updates, Level::None);
        assert!(!p.delete);
        assert!(!p.shell);

        assert_eq!(Permissions::from_stored(""), Permissions::default());
        assert_eq!(Permissions::from_stored("[]"), Permissions::default());
    }

    #[test]
    fn host_shell_lasts_an_hour() {
        let mut g = base_grant();
        g.host_shell_until = Some(NOW + 3600);
        assert!(g.may(Area::HostShell, Level::Write, NOW));
        assert!(g.may(Area::HostShell, Level::Write, NOW + 3599));
        assert!(!g.may(Area::HostShell, Level::Write, NOW + 3600));

        // Hub clock set back: more than 1 h left counts as off, not a longer hour.
        g.host_shell_until = Some(NOW + 3601);
        assert!(!g.may(Area::HostShell, Level::Write, NOW));
    }

    #[test]
    fn needs_fresh_only_for_more_risk() {
        let check = |label: &str, before: KeyGrant, after: KeyGrant, expected: bool| {
            assert_eq!(needs_fresh(&before, &after, NOW), expected, "{label}");
        };

        // Not fresh: less risk or non-risky changes on a key with updates: Write on {a}.
        let b = base_grant();
        let mut a = b.clone();
        a.permissions.logs = ReadLevel::Read;
        check("logs none -> read", b.clone(), a, false);

        let mut a = b.clone();
        a.name = "renamed".to_owned();
        check("name changed", b.clone(), a, false);

        let mut a = b.clone();
        a.permissions.updates = Level::Read;
        check("updates write -> read", b.clone(), a, false);

        let mut a = b.clone();
        a.hosts = KeyHosts::Only(BTreeSet::new());
        check("host a removed", b.clone(), a, false);

        let mut a = b.clone();
        a.enabled = false;
        check("turned off", b.clone(), a, false);

        let mut a = b.clone();
        a.expires_at = NOW + 7 * DAY;
        check("end date earlier", b.clone(), a, false);

        // Fresh: more risk on a key with updates: Write on {a}.
        let mut a = b.clone();
        a.permissions.delete = true;
        check("delete on", b.clone(), a, true);

        let mut a = b.clone();
        a.permissions.shell = true;
        check("shell on", b.clone(), a, true);

        let mut a = b.clone();
        a.hosts = hosts(&["a", "b"]);
        check("host b added", b.clone(), a, true);

        let mut a = b.clone();
        a.hosts = KeyHosts::All;
        check("hosts -> All", b.clone(), a, true);

        let mut a = b.clone();
        a.expires_at = NOW + 90 * DAY;
        check("end date later", b.clone(), a, true);

        let mut off = b.clone();
        off.enabled = false;
        check("off -> on", off, b.clone(), true);

        let mut expired = b.clone();
        expired.expires_at = NOW - 1;
        check("expired -> extended", expired, b.clone(), true);

        let mut a = b.clone();
        a.host_shell_until = Some(NOW + 3600);
        check("host_shell_until set", b.clone(), a, true);

        let mut hs_before = b.clone();
        hs_before.host_shell_until = Some(NOW + 1800);
        let mut hs_after = b.clone();
        hs_after.host_shell_until = Some(NOW + 3600);
        check("host_shell_until moved later", hs_before, hs_after, true);

        // The same five widenings for a key with reads only: never fresh.
        let mut ro = base_grant();
        ro.permissions = Permissions {
            hosts: ReadLevel::Read,
            instances: Level::Read,
            logs: ReadLevel::Read,
            ..Permissions::default()
        };

        let mut a = ro.clone();
        a.hosts = hosts(&["a", "b"]);
        check("read-only: host b added", ro.clone(), a, false);

        let mut a = ro.clone();
        a.hosts = KeyHosts::All;
        check("read-only: hosts -> All", ro.clone(), a, false);

        let mut a = ro.clone();
        a.expires_at = NOW + 90 * DAY;
        check("read-only: end date later", ro.clone(), a, false);

        let mut ro_off = ro.clone();
        ro_off.enabled = false;
        check("read-only: off -> on", ro_off, ro.clone(), false);

        let mut ro_expired = ro.clone();
        ro_expired.expires_at = NOW - 1;
        check(
            "read-only: expired -> extended",
            ro_expired,
            ro.clone(),
            false,
        );

        // Turning delete on while the key is off: no; turning it on asks.
        let mut off_before = base_grant();
        off_before.enabled = false;
        let mut off_after = off_before.clone();
        off_after.permissions.delete = true;
        check("delete on while off", off_before, off_after.clone(), false);

        let mut turned_on = off_after.clone();
        turned_on.enabled = true;
        check("turning on with delete", off_after, turned_on, true);
    }
}
