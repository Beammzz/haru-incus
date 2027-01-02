//! Cleanup of a NixOS host: which old generations go, and the weekly run.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::generations;
use super::runner::RunStatus;
use crate::info;

/// How many of the newest generations stay, unless the host says otherwise.
pub const KEEP: u32 = 5;
/// Time between two automatic cleanups.
pub const INTERVAL_SECS: i64 = 7 * 24 * 60 * 60;
/// How often the agent looks whether one is due. Also the first time, so that
/// none runs while the host is still starting.
pub const LOOK_EVERY: Duration = Duration::from_secs(30 * 60);
/// A clock before this (2024) hasn't been set yet, as on a phone that boots.
const CLOCK_IS_SET: i64 = 1_704_067_200;

/// What a host allows, from `services.incus-ui-agent.update.cleanup`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupConfig {
    pub keep: u32,
    pub automatic: bool,
}

impl Default for CleanupConfig {
    fn default() -> Self {
        Self {
            keep: KEEP,
            automatic: false,
        }
    }
}

/// Reply payload for `host.cleanup.info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupInfo {
    pub keep: u32,
    pub automatic: bool,
    /// The generations a cleanup would delete now, newest first.
    pub removable: Vec<u32>,
    pub last: Option<RunStatus>,
    /// The end of the log of `last`.
    pub log: String,
}

/// The generations that a cleanup deletes: all but the `keep` newest, the
/// current one, the one that runs and the one that was booted. None if the
/// current one can't be told from the others.
pub fn removable(root: &Path, keep: u32) -> anyhow::Result<Vec<u32>> {
    let all = generations::list(root)?;
    if !all.iter().any(|g| g.current) {
        return Ok(Vec::new());
    }
    // Not the current one after a switch that failed, or by hand.
    let live = info::link_target(root, "run/current-system");
    Ok(all
        .into_iter()
        .skip(keep as usize)
        .filter(|g| !g.current && !g.booted && live.as_ref() != Some(&g.system))
        .map(|g| g.number)
        .collect())
}

/// What `nix store gc` says it freed, such as `4.2 GiB`.
pub(super) fn freed(stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    let line = text.lines().rev().find(|l| l.contains(" freed"))?;
    let amount = line.rsplit(", ").next()?.split(" freed").next()?.trim();
    (!amount.is_empty() && amount.len() <= 32).then(|| amount.to_owned())
}

fn stamp_path(updates_dir: &Path) -> PathBuf {
    updates_dir.join("cleaned-at")
}

/// Count the week until the next automatic cleanup from `now`.
pub(super) fn stamp(updates_dir: &Path, now: i64) {
    let path = stamp_path(updates_dir);
    if let Err(e) = std::fs::write(&path, now.to_string()) {
        tracing::warn!("writing {}: {e}", path.display());
    }
}

/// Whether the last cleanup was a week ago. The week starts when it is first
/// asked, so a host isn't cleaned right after it got this.
pub(super) fn is_due(updates_dir: &Path, now: i64) -> bool {
    if now < CLOCK_IS_SET {
        return false;
    }
    let since = std::fs::read_to_string(stamp_path(updates_dir))
        .ok()
        .and_then(|text| text.trim().parse::<i64>().ok())
        // From a clock that was wrong.
        .filter(|since| (CLOCK_IS_SET..=now).contains(since));
    match since {
        Some(since) => now - since >= INTERVAL_SECS,
        None => {
            stamp(updates_dir, now);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("iua-clean-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A host with the generations 1 to `newest`, `/nix/store/<n>` each.
    fn host(tag: &str, newest: u32, current: u32, live: u32, booted: u32) -> PathBuf {
        let root = temp(tag);
        let profiles = root.join("nix/var/nix/profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        std::fs::create_dir_all(root.join("run")).unwrap();
        for n in 1..=newest {
            let link = profiles.join(format!("system-{n}-link"));
            symlink(format!("/nix/store/{n}"), link).unwrap();
        }
        symlink(format!("system-{current}-link"), profiles.join("system")).unwrap();
        symlink(
            format!("/nix/store/{live}"),
            root.join("run/current-system"),
        )
        .unwrap();
        symlink(
            format!("/nix/store/{booted}"),
            root.join("run/booted-system"),
        )
        .unwrap();
        root
    }

    #[test]
    fn the_newest_and_those_in_use_stay() {
        for (tag, newest, current, live, booted, keep, gone) in [
            ("plain", 8, 8, 8, 8, 5, vec![3, 2, 1]),
            ("few", 5, 5, 5, 5, 5, vec![]),
            ("booted", 8, 8, 8, 2, 5, vec![3, 1]),
            ("rolled-back", 8, 1, 1, 8, 5, vec![3, 2]),
            ("live", 8, 8, 3, 2, 5, vec![1]),
            ("one", 3, 3, 3, 3, 1, vec![2, 1]),
        ] {
            let root = host(tag, newest, current, live, booted);
            assert_eq!(removable(&root, keep).unwrap(), gone, "{tag}");
            std::fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn nothing_goes_if_the_current_one_is_unknown() {
        let root = host("unknown", 8, 8, 8, 8);
        std::fs::remove_file(root.join("nix/var/nix/profiles/system")).unwrap();
        assert_eq!(removable(&root, 5).unwrap(), Vec::<u32>::new());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn what_was_freed_is_read_from_nix() {
        for (said, got) in [
            ("12 store paths deleted, 4.2 GiB freed\n", Some("4.2 GiB")),
            (
                "1234 store paths deleted, 812.55 MiB freed",
                Some("812.55 MiB"),
            ),
            ("nothing to say\n", None),
            ("", None),
        ] {
            assert_eq!(freed(said.as_bytes()).as_deref(), got, "{said}");
        }
    }

    #[test]
    fn a_cleanup_is_due_a_week_after_the_last() {
        let dir = temp("due");
        let now = 1_800_000_000;
        assert!(!is_due(&dir, 1000), "the clock isn't set");
        assert!(!stamp_path(&dir).exists());
        assert!(!is_due(&dir, now), "the week starts now");
        assert!(!is_due(&dir, now + INTERVAL_SECS - 1));
        assert!(is_due(&dir, now + INTERVAL_SECS));
        stamp(&dir, now + INTERVAL_SECS);
        assert!(!is_due(&dir, now + INTERVAL_SECS + 1));
        // The last one was at a time that hasn't come yet.
        assert!(!is_due(&dir, now));
        assert!(is_due(&dir, now + INTERVAL_SECS));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
