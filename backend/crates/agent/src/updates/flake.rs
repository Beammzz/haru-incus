//! `flake.lock` v7 parsing/diffing and `nix build --dry-run` output parsing.

use std::collections::BTreeMap;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Maximum length of `raw_output` retained from `nix build --dry-run` (64 KiB).
pub const MAX_RAW_OUTPUT: usize = 64 * 1024;

/// Whether an update or preview touches only `incus-ui` or all flake inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateScope {
    IncusUi,
    All,
}

/// Comparison of one root flake input between the lock on disk and a fresh lock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlakeInputStatus {
    pub name: String,
    pub current_rev: Option<String>,
    pub current_date: Option<i64>,
    pub latest_rev: Option<String>,
    pub latest_date: Option<i64>,
    pub update_available: bool,
}

/// Parsed summary of `nix build --dry-run` stderr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DryRunSummary {
    pub to_build: Vec<String>,
    pub to_fetch: Vec<String>,
    pub download_size: Option<String>,
    pub unpacked_size: Option<String>,
    pub raw_output: String,
}

/// Result of `host.update.preview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePreviewResult {
    pub scope: UpdateScope,
    pub inputs: Vec<FlakeInputStatus>,
    pub to_build: Vec<String>,
    pub to_fetch: Vec<String>,
    pub download_size: Option<String>,
    pub unpacked_size: Option<String>,
    pub raw_output: String,
}

#[derive(Deserialize)]
struct LockFile {
    version: u32,
    #[serde(default = "default_root")]
    root: String,
    nodes: BTreeMap<String, LockNode>,
}

fn default_root() -> String {
    "root".to_owned()
}

#[derive(Deserialize)]
struct LockNode {
    #[serde(default)]
    inputs: BTreeMap<String, Value>,
    locked: Option<LockedRef>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LockedRef {
    rev: Option<String>,
    nar_hash: Option<String>,
    last_modified: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InputPin {
    /// The commit, or the hash of the content where there is none.
    rev: Option<String>,
    nar_hash: Option<String>,
    last_modified: Option<i64>,
}

impl InputPin {
    /// Whether both lock the same content. Locking a tarball anew can lose its
    /// `rev` and `lastModified`, so the hash decides where both have one.
    fn same_content(&self, other: &Self) -> bool {
        match (&self.nar_hash, &other.nar_hash) {
            (Some(a), Some(b)) => a == b,
            _ => {
                self.rev == other.rev
                    && (self.rev.is_some() || self.last_modified == other.last_modified)
            }
        }
    }
}

fn parse_root_inputs(json: &str) -> anyhow::Result<BTreeMap<String, InputPin>> {
    let lock: LockFile = serde_json::from_str(json).context("parsing flake.lock JSON")?;
    anyhow::ensure!(
        lock.version == 7,
        "unsupported flake.lock version {} (expected 7)",
        lock.version
    );
    let root = lock
        .nodes
        .get(&lock.root)
        .with_context(|| format!("missing root node {:?}", lock.root))?;

    let mut out = BTreeMap::new();
    for (name, target) in &root.inputs {
        let Some(node_id) = target.as_str() else {
            // Skip `follows` arrays and any non-string indirection.
            continue;
        };
        let node = lock
            .nodes
            .get(node_id)
            .with_context(|| format!("missing node {node_id:?} for input {name:?}"))?;
        let pin = match &node.locked {
            Some(l) => InputPin {
                rev: l.rev.clone().or_else(|| l.nar_hash.clone()),
                nar_hash: l.nar_hash.clone(),
                last_modified: l.last_modified,
            },
            None => InputPin {
                rev: None,
                nar_hash: None,
                last_modified: None,
            },
        };
        out.insert(name.clone(), pin);
    }
    Ok(out)
}

/// Diff root inputs between two `flake.lock` v7 documents, sorted by input name.
pub fn diff_locks(old_json: &str, new_json: &str) -> anyhow::Result<Vec<FlakeInputStatus>> {
    let old_inputs = parse_root_inputs(old_json).context("reading current flake.lock")?;
    let new_inputs = parse_root_inputs(new_json).context("reading updated flake.lock")?;

    let mut statuses = Vec::with_capacity(new_inputs.len());
    for (name, next) in new_inputs {
        let prev = old_inputs.get(&name);
        let update_available = !prev.is_some_and(|old| old.same_content(&next));
        // What is locked now also names the latest then: `next` may have lost it.
        let latest = match prev {
            Some(old) if !update_available => old.clone(),
            _ => next,
        };
        statuses.push(FlakeInputStatus {
            name,
            current_rev: prev.and_then(|p| p.rev.clone()),
            current_date: prev.and_then(|p| p.last_modified),
            latest_rev: latest.rev,
            latest_date: latest.last_modified,
            update_available,
        });
    }
    Ok(statuses)
}

/// `new_json` with the `locked` entry of `old_json` for every root input whose
/// content is the same. [`diff_locks`] calls those unchanged, so they are: a
/// tarball locked anew would lose its `rev` and `lastModified`, which the
/// system it builds can depend on. With nothing changed at all, it is `old_json`.
pub fn keep_unchanged_pins(old_json: &str, new_json: &str) -> anyhow::Result<String> {
    let old: Value = serde_json::from_str(old_json).context("parsing current flake.lock")?;
    let mut new: Value = serde_json::from_str(new_json).context("parsing updated flake.lock")?;
    let mut kept = false;
    for (name, id) in root_nodes(&new) {
        // A node's id can differ between the two, its input's name can't.
        let Some((_, old_id)) = root_nodes(&old).into_iter().find(|(n, _)| *n == name) else {
            continue;
        };
        let before = &old["nodes"][&old_id];
        let Some(after) = new["nodes"].get_mut(&id) else {
            continue;
        };
        let same = before["locked"]["narHash"].is_string()
            && before["locked"]["narHash"] == after["locked"]["narHash"]
            && before["original"] == after["original"];
        if same && before["locked"] != after["locked"] {
            after["locked"] = before["locked"].clone();
            kept = true;
        }
    }
    if !kept {
        return Ok(new_json.to_owned());
    }
    if new == old {
        return Ok(old_json.to_owned());
    }
    // As nix writes it.
    let text = serde_json::to_string_pretty(&new).context("writing flake.lock")?;
    Ok(text + "\n")
}

/// The root inputs that have a node of their own: name and node id.
fn root_nodes(lock: &Value) -> Vec<(String, String)> {
    let root = lock["root"].as_str().unwrap_or("root");
    let inputs = lock["nodes"][root]["inputs"].as_object();
    let own = |(name, id): (&String, &Value)| Some((name.clone(), id.as_str()?.to_owned()));
    inputs.into_iter().flatten().filter_map(own).collect()
}

enum DryRunSection {
    Build,
    Fetch,
}

/// Parse `nix build --dry-run` stderr into derivations to build, paths to fetch,
/// download/unpacked sizes, and a tail-truncated copy of `stderr`.
pub fn parse_dry_run(stderr: &str) -> DryRunSummary {
    let mut to_build = Vec::new();
    let mut to_fetch = Vec::new();
    let mut download_size = None;
    let mut unpacked_size = None;
    let mut section = None;

    for line in stderr.lines() {
        let trimmed = line.trim();
        if is_build_header(trimmed) {
            section = Some(DryRunSection::Build);
            continue;
        }
        if let Some((dl, un)) = parse_fetch_header(trimmed) {
            if dl.is_some() {
                download_size = dl;
            }
            if un.is_some() {
                unpacked_size = un;
            }
            section = Some(DryRunSection::Fetch);
            continue;
        }
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("/nix/store/") {
            let name = strip_store_name(trimmed);
            match section {
                Some(DryRunSection::Build) => to_build.push(name),
                Some(DryRunSection::Fetch) => to_fetch.push(name),
                None => {}
            }
        } else {
            section = None;
        }
    }

    DryRunSummary {
        to_build,
        to_fetch,
        download_size,
        unpacked_size,
        raw_output: truncate_tail_utf8(stderr, MAX_RAW_OUTPUT),
    }
}

fn is_build_header(line: &str) -> bool {
    if line == "this derivation will be built:" {
        return true;
    }
    let Some(rest) = line.strip_prefix("these ") else {
        return false;
    };
    let Some(count) = rest.strip_suffix(" derivations will be built:") else {
        return false;
    };
    !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit())
}

/// Match `this path will be fetched [(...)]:` or `these N paths will be fetched [(...)]:`.
fn parse_fetch_header(line: &str) -> Option<(Option<String>, Option<String>)> {
    let rest = if let Some(r) = line.strip_prefix("this path will be fetched") {
        r
    } else {
        let after_these = line.strip_prefix("these ")?;
        let (count, after_count) = after_these.split_once(' ')?;
        if count.is_empty() || !count.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        after_count.strip_prefix("paths will be fetched")?
    };

    if rest == ":" {
        return Some((None, None));
    }
    let sizes = rest.strip_prefix(" (")?.strip_suffix("):")?;
    let mut download = None;
    let mut unpacked = None;
    for part in sizes.split(',') {
        let part = part.trim();
        if let Some(v) = part.strip_suffix(" download") {
            download = Some(v.trim().to_owned());
        } else if let Some(v) = part.strip_suffix(" unpacked") {
            unpacked = Some(v.trim().to_owned());
        }
    }
    Some((download, unpacked))
}

fn strip_store_name(path: &str) -> String {
    let without_prefix = match path.strip_prefix("/nix/store/") {
        Some(rest)
            if rest.len() > 33
                && rest.as_bytes()[32] == b'-'
                && rest.as_bytes()[..32]
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric()) =>
        {
            &rest[33..]
        }
        _ => path,
    };
    without_prefix
        .strip_suffix(".drv")
        .unwrap_or(without_prefix)
        .to_owned()
}

/// Keep at most the last `max_bytes` bytes of `s`, aligned to a UTF-8 char boundary.
pub(crate) fn truncate_tail_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut start = s.len() - max_bytes;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_locks_detects_updated_and_unchanged_inputs() {
        let old_lock = r#"{
  "version": 7,
  "root": "root",
  "nodes": {
    "root": {
      "inputs": {
        "incus-ui": "incus-ui",
        "nixpkgs": "nixpkgs",
        "local-mod": "local-mod",
        "followed": ["nixpkgs"]
      }
    },
    "incus-ui": {
      "locked": {
        "lastModified": 1700000000,
        "narHash": "sha256-old-ui",
        "rev": "1111111111111111111111111111111111111111"
      }
    },
    "nixpkgs": {
      "locked": {
        "lastModified": 1700000100,
        "narHash": "sha256-same-pkgs",
        "rev": "2222222222222222222222222222222222222222"
      }
    },
    "local-mod": {
      "locked": {
        "lastModified": 1700000200,
        "narHash": "sha256-old-local"
      }
    }
  }
}"#;
        let new_lock = r#"{
  "version": 7,
  "root": "root",
  "nodes": {
    "root": {
      "inputs": {
        "incus-ui": "incus-ui_2",
        "nixpkgs": "nixpkgs",
        "local-mod": "local-mod",
        "new-input": "new-input",
        "followed": ["nixpkgs"]
      }
    },
    "incus-ui_2": {
      "locked": {
        "lastModified": 1700010000,
        "narHash": "sha256-new-ui",
        "rev": "3333333333333333333333333333333333333333"
      }
    },
    "nixpkgs": {
      "locked": {
        "lastModified": 1700000100,
        "narHash": "sha256-same-pkgs",
        "rev": "2222222222222222222222222222222222222222"
      }
    },
    "local-mod": {
      "locked": {
        "lastModified": 1700010200,
        "narHash": "sha256-new-local"
      }
    },
    "new-input": {
      "locked": {
        "lastModified": 1700010300,
        "rev": "4444444444444444444444444444444444444444"
      }
    }
  }
}"#;

        let diff = diff_locks(old_lock, new_lock).unwrap();
        assert_eq!(
            diff,
            vec![
                FlakeInputStatus {
                    name: "incus-ui".into(),
                    current_rev: Some("1111111111111111111111111111111111111111".into()),
                    current_date: Some(1700000000),
                    latest_rev: Some("3333333333333333333333333333333333333333".into()),
                    latest_date: Some(1700010000),
                    update_available: true,
                },
                FlakeInputStatus {
                    name: "local-mod".into(),
                    current_rev: Some("sha256-old-local".into()),
                    current_date: Some(1700000200),
                    latest_rev: Some("sha256-new-local".into()),
                    latest_date: Some(1700010200),
                    update_available: true,
                },
                FlakeInputStatus {
                    name: "new-input".into(),
                    current_rev: None,
                    current_date: None,
                    latest_rev: Some("4444444444444444444444444444444444444444".into()),
                    latest_date: Some(1700010300),
                    update_available: true,
                },
                FlakeInputStatus {
                    name: "nixpkgs".into(),
                    current_rev: Some("2222222222222222222222222222222222222222".into()),
                    current_date: Some(1700000100),
                    latest_rev: Some("2222222222222222222222222222222222222222".into()),
                    latest_date: Some(1700000100),
                    update_available: false,
                },
            ]
        );
    }

    /// As a pinned nixpkgs tarball does: locked anew, only the hash is left.
    #[test]
    fn diff_locks_ignores_a_lost_rev_with_the_same_content() {
        let lock = |locked: &str| {
            format!(
                r#"{{"version": 7, "root": "root", "nodes": {{
                    "root": {{"inputs": {{"nixpkgs-kernel": "nixpkgs-kernel"}}}},
                    "nixpkgs-kernel": {{"locked": {locked}}}
                }}}}"#
            )
        };
        let old = lock(
            r#"{"lastModified": 1700000100, "narHash": "sha256-same",
                "rev": "2222222222222222222222222222222222222222"}"#,
        );
        let unchanged = FlakeInputStatus {
            name: "nixpkgs-kernel".into(),
            current_rev: Some("2222222222222222222222222222222222222222".into()),
            current_date: Some(1700000100),
            latest_rev: Some("2222222222222222222222222222222222222222".into()),
            latest_date: Some(1700000100),
            update_available: false,
        };
        let relocked = lock(r#"{"lastModified": 315532800, "narHash": "sha256-same"}"#);
        assert_eq!(diff_locks(&old, &relocked).unwrap(), vec![unchanged]);

        // Other content is an update, with or without a rev.
        let moved = lock(r#"{"lastModified": 315532800, "narHash": "sha256-other"}"#);
        let diff = diff_locks(&old, &moved).unwrap();
        assert!(diff[0].update_available);
        assert_eq!(diff[0].latest_rev.as_deref(), Some("sha256-other"));
    }

    #[test]
    fn keep_unchanged_pins_restores_what_was_lost() {
        let lock = |kernel_id: &str, kernel: &str, nixpkgs: &str| {
            format!(
                r#"{{"version": 7, "root": "root", "nodes": {{
                    "root": {{"inputs": {{"kernel": "{kernel_id}", "nixpkgs": "nixpkgs", "f": ["kernel"]}}}},
                    "{kernel_id}": {{"locked": {kernel}, "original": {{"type": "tarball"}}}},
                    "nixpkgs": {{"locked": {{"narHash": "{nixpkgs}"}}}}
                }}}}"#
            )
        };
        let pinned = r#"{"lastModified": 1700000100, "narHash": "sha256-same", "rev": "2222"}"#;
        let bare = r#"{"narHash": "sha256-same"}"#;
        let old = lock("kernel", pinned, "sha256-old");

        // The other input moved: only the kernel's entry is put back.
        let kept = keep_unchanged_pins(&old, &lock("kernel_2", bare, "sha256-new")).unwrap();
        let want: Value = serde_json::from_str(&lock("kernel_2", pinned, "sha256-new")).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&kept).unwrap(), want);
        assert!(kept.ends_with("}\n"), "{kept}");

        // Nothing else changed: the file stays as it is, byte for byte.
        let relocked = lock("kernel", bare, "sha256-old");
        assert_eq!(keep_unchanged_pins(&old, &relocked).unwrap(), old);

        // Other content, or another source in the flake.nix, is a real change.
        let moved = lock("kernel", r#"{"narHash": "sha256-other"}"#, "sha256-old");
        assert_eq!(keep_unchanged_pins(&old, &moved).unwrap(), moved);
        let elsewhere = relocked.replace("tarball", "github");
        assert_eq!(keep_unchanged_pins(&old, &elsewhere).unwrap(), elsewhere);
    }

    #[test]
    fn parse_dry_run_handles_singular_and_plural_and_sizes() {
        let singular = "\
this derivation will be built:
  /nix/store/0123456789abcdfghijklmnpqrsvwxyz-incus-ui-agent-0.1.0.drv
this path will be fetched (1.25 MiB download, 4.50 MiB unpacked):
  /nix/store/0123456789abcdfghijklmnpqrsvwxyz-curl-8.10.0
";
        let s = parse_dry_run(singular);
        assert_eq!(s.to_build, vec!["incus-ui-agent-0.1.0"]);
        assert_eq!(s.to_fetch, vec!["curl-8.10.0"]);
        assert_eq!(s.download_size.as_deref(), Some("1.25 MiB"));
        assert_eq!(s.unpacked_size.as_deref(), Some("4.50 MiB"));
        assert_eq!(s.raw_output, singular);

        let plural = "\
warning: dirty tree
these 2 derivations will be built:
  /nix/store/0123456789abcdfghijklmnpqrsvwxyz-unit-incus-ui-agent.service.drv
  /nix/store/zyxwvrsqpnmkljihgfdcbarqponm1234-nixos-system-homelab-26.05.drv
these 2 paths will be fetched (12.34 MiB download, 56.78 MiB unpacked):
  /nix/store/0123456789abcdfghijklmnpqrsvwxyz-openssl-3.3.2
  /nix/store/zyxwvrsqpnmkljihgfdcbarqponm1234-glibc-2.40
done
";
        let p = parse_dry_run(plural);
        assert_eq!(
            p.to_build,
            vec!["unit-incus-ui-agent.service", "nixos-system-homelab-26.05"]
        );
        assert_eq!(p.to_fetch, vec!["openssl-3.3.2", "glibc-2.40"]);
        assert_eq!(p.download_size.as_deref(), Some("12.34 MiB"));
        assert_eq!(p.unpacked_size.as_deref(), Some("56.78 MiB"));
        assert_eq!(p.raw_output, plural);

        // Truncates raw_output to last 64 KiB on a UTF-8 boundary.
        let prefix = "é".repeat(40_000); // 80,000 bytes (2 bytes per char)
        let long_stderr = format!("{prefix}\n{singular}");
        let t = parse_dry_run(&long_stderr);
        assert!(t.raw_output.len() <= 64 * 1024);
        assert!(t.raw_output.ends_with(singular));
    }

    #[test]
    fn parse_dry_run_empty_when_nothing_to_do() {
        let out = parse_dry_run("warning: Git tree is dirty\n");
        assert!(out.to_build.is_empty());
        assert!(out.to_fetch.is_empty());
        assert_eq!(out.download_size, None);
        assert_eq!(out.unpacked_size, None);
        assert_eq!(out.raw_output, "warning: Git tree is dirty\n");

        let empty = parse_dry_run("");
        assert!(empty.to_build.is_empty());
        assert!(empty.to_fetch.is_empty());
        assert_eq!(empty.download_size, None);
        assert_eq!(empty.unpacked_size, None);
        assert_eq!(empty.raw_output, "");
    }
}
