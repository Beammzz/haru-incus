//! Read-only listing of NixOS system generations under `/nix/var/nix/profiles`.

use std::io::ErrorKind;
use std::path::Path;
use std::time::UNIX_EPOCH;

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::info;

/// One NixOS system generation from `/nix/var/nix/profiles/system-*-link`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Generation {
    pub number: u32,
    pub system: String,
    pub created_at: i64,
    pub current: bool,
    pub booted: bool,
    pub kernel: Option<String>,
    pub nixos_version: Option<String>,
}

/// Scan `<root>/nix/var/nix/profiles/system-*-link` and return generations newest first.
/// Returns an empty list when the profiles directory does not exist (non-NixOS host).
pub fn list(root: &Path) -> anyhow::Result<Vec<Generation>> {
    let profiles_dir = root.join("nix/var/nix/profiles");
    let entries = match std::fs::read_dir(&profiles_dir) {
        Ok(e) => e,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", profiles_dir.display())),
    };

    let current_link = read_link_target(&profiles_dir.join("system"));
    let current_link_name = current_link
        .as_deref()
        .and_then(|s| Path::new(s).file_name())
        .and_then(|n| n.to_str())
        .filter(|n| parse_generation_number(n).is_some())
        .map(str::to_owned);
    let booted_system = info::link_target(root, "run/booted-system");

    let mut gens = Vec::new();
    for entry in entries {
        let entry =
            entry.with_context(|| format!("reading entry in {}", profiles_dir.display()))?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Some(number) = parse_generation_number(name) else {
            continue;
        };
        let path = entry.path();
        let Some(system) = read_link_target(&path) else {
            continue;
        };
        // Use symlink_metadata so we read when the generation link was created,
        // not the canonicalized /nix/store epoch timestamp.
        let created_at = std::fs::symlink_metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        let current = match &current_link_name {
            Some(cur_name) => cur_name == name,
            None => current_link.as_deref() == Some(system.as_str()),
        };
        let booted = booted_system.as_deref() == Some(system.as_str());

        let (kernel, nixos_version) = match system.strip_prefix('/') {
            Some(rel) => (
                info::kernel_target(root, rel),
                read_nixos_version(&root.join(rel)),
            ),
            None => {
                let sys_path = profiles_dir.join(&system);
                let kernel = read_link_target(&sys_path.join("kernel"))
                    .or_else(|| read_link_target(&sys_path.join("kernel-modules")));
                (kernel, read_nixos_version(&sys_path))
            }
        };

        gens.push(Generation {
            number,
            system,
            created_at,
            current,
            booted,
            kernel,
            nixos_version,
        });
    }

    gens.sort_by_key(|g| std::cmp::Reverse(g.number));
    Ok(gens)
}

fn parse_generation_number(name: &str) -> Option<u32> {
    let num = name.strip_prefix("system-")?.strip_suffix("-link")?;
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    num.parse().ok()
}

fn read_link_target(path: &Path) -> Option<String> {
    std::fs::read_link(path)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

fn read_nixos_version(sys_path: &Path) -> Option<String> {
    std::fs::read_to_string(sys_path.join("nixos-version"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_root(tag: &str) -> std::path::PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "iua-gen-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn lists_generations_newest_first_with_current_and_booted() {
        let root = temp_root("list");
        let profiles = root.join("nix/var/nix/profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        std::fs::create_dir_all(root.join("run")).unwrap();

        let sys1 = "/nix/store/111-nixos-system-homelab-26.05";
        let sys2 = "/nix/store/222-nixos-system-homelab-26.05";
        let sys3 = "/nix/store/333-nixos-system-homelab-26.05";

        // Populate system dirs under root for version & kernel lookup.
        for (sys, ver, kernel_rel, kernel_tgt) in [
            (sys1, "26.05pre1", "kernel", "/nix/store/k1-linux"),
            (
                sys2,
                "26.05pre2",
                "kernel-modules",
                "/nix/store/km2-modules",
            ),
        ] {
            let dir = root.join(sys.trim_start_matches('/'));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("nixos-version"), format!("{ver}\n")).unwrap();
            symlink(kernel_tgt, dir.join(kernel_rel)).unwrap();
        }
        // Generation 3 has no nixos-version or kernel dir (optional fields -> None).

        symlink(sys1, profiles.join("system-1-link")).unwrap();
        symlink(sys2, profiles.join("system-2-link")).unwrap();
        symlink(sys3, profiles.join("system-10-link")).unwrap();
        // Non-matching entries must be ignored.
        symlink(sys1, profiles.join("system-abc-link")).unwrap();
        symlink(sys1, profiles.join("system-+5-link")).unwrap();
        symlink(sys1, profiles.join("other-4-link")).unwrap();

        symlink("system-10-link", profiles.join("system")).unwrap();
        symlink(sys2, root.join("run/booted-system")).unwrap();

        let gens = list(&root).unwrap();
        assert_eq!(gens.len(), 3);

        assert_eq!(gens[0].number, 10);
        assert_eq!(gens[0].system, sys3);
        assert!(gens[0].current);
        assert!(!gens[0].booted);
        assert_eq!(gens[0].kernel, None);
        assert_eq!(gens[0].nixos_version, None);
        assert!(gens[0].created_at > 0);

        assert_eq!(gens[1].number, 2);
        assert_eq!(gens[1].system, sys2);
        assert!(!gens[1].current);
        assert!(gens[1].booted);
        assert_eq!(gens[1].kernel.as_deref(), Some("/nix/store/km2-modules"));
        assert_eq!(gens[1].nixos_version.as_deref(), Some("26.05pre2"));
        assert!(gens[1].created_at > 0);

        assert_eq!(gens[2].number, 1);
        assert_eq!(gens[2].system, sys1);
        assert!(!gens[2].current);
        assert!(!gens[2].booted);
        assert_eq!(gens[2].kernel.as_deref(), Some("/nix/store/k1-linux"));
        assert_eq!(gens[2].nixos_version.as_deref(), Some("26.05pre1"));
        assert!(gens[2].created_at > 0);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn missing_profiles_dir_returns_empty() {
        let root = temp_root("missing");
        assert_eq!(list(&root).unwrap(), vec![]);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
