//! Integration tests for `host.update.check`, `host.update.preview`, and `host.generations`.

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use agent::host_shell::HostShell;
use agent::incus::Incus;
use agent::link::{self, Ctx, UpdateConfig};
use agent::updates::{UpdateCheckResult, UpdatePreviewResult, UpdateScope, Updates};
use protocol::AgentMsg;
use serde_json::{Value, json};

mod common;
use common::{fixture_root, temp_dir, write_executable, write_fake_nix};

fn old_lock_json() -> &'static str {
    r#"{
  "version": 7,
  "root": "root",
  "nodes": {
    "root": {
      "inputs": {
        "incus-ui": "incus-ui",
        "nixpkgs": "nixpkgs"
      }
    },
    "incus-ui": {
      "locked": {
        "lastModified": 1700000000,
        "rev": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
      }
    },
    "nixpkgs": {
      "locked": {
        "lastModified": 1700000000,
        "rev": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
      }
    }
  }
}"#
}

fn new_lock_all_json() -> &'static str {
    r#"{
  "version": 7,
  "root": "root",
  "nodes": {
    "root": {
      "inputs": {
        "incus-ui": "incus-ui_2",
        "nixpkgs": "nixpkgs_2"
      }
    },
    "incus-ui_2": {
      "locked": {
        "lastModified": 1700010000,
        "rev": "cccccccccccccccccccccccccccccccccccccccc"
      }
    },
    "nixpkgs_2": {
      "locked": {
        "lastModified": 1700020000,
        "rev": "dddddddddddddddddddddddddddddddddddddddd"
      }
    }
  }
}"#
}

fn new_lock_incus_ui_only_json() -> &'static str {
    r#"{
  "version": 7,
  "root": "root",
  "nodes": {
    "root": {
      "inputs": {
        "incus-ui": "incus-ui_2",
        "nixpkgs": "nixpkgs"
      }
    },
    "incus-ui_2": {
      "locked": {
        "lastModified": 1700010000,
        "rev": "cccccccccccccccccccccccccccccccccccccccc"
      }
    },
    "nixpkgs": {
      "locked": {
        "lastModified": 1700000000,
        "rev": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
      }
    }
  }
}"#
}

fn update_ctx(root: PathBuf, update: Option<UpdateConfig>, nix_bin: PathBuf) -> Arc<Ctx> {
    Arc::new(Ctx {
        incus: Incus::new("/nonexistent"),
        sftp_server: None,
        state_dir: root.join("var/lib/incus-ui-agent"),
        root,
        host_shell: HostShell {
            program: "/nonexistent".into(),
            args: vec![],
            user: "nobody".into(),
        },
        update,
        is_hub_host: false,
        updates: Updates::with_nix_bin(nix_bin),
        pulse: agent::pulse::Pulse::default(),
    })
}

fn setup_flake_dir(tag: &str) -> PathBuf {
    let flake = temp_dir(tag);
    std::fs::write(flake.join("flake.nix"), "{ }\n").unwrap();
    std::fs::write(flake.join("flake.lock"), old_lock_json()).unwrap();
    flake
}

fn unwrap_ok(msg: AgentMsg) -> Value {
    match msg {
        AgentMsg::Res {
            ok: true,
            data: Some(data),
            error: None,
            ..
        } => data,
        other => panic!("expected ok response, got {other:?}"),
    }
}

fn unwrap_err_code(msg: AgentMsg) -> String {
    match msg {
        AgentMsg::Res {
            ok: false,
            error: Some(err),
            ..
        } => err.code,
        other => panic!("expected error response, got {other:?}"),
    }
}

#[tokio::test]
async fn check_diffs_without_modifying_flake_lock() {
    let root = fixture_root();
    // Simulate a kernel change between booted and current systems.
    std::fs::create_dir_all(root.join("nix/store/sys-a")).unwrap();
    std::fs::create_dir_all(root.join("nix/store/sys-b")).unwrap();
    symlink("/nix/store/kern-old", root.join("nix/store/sys-a/kernel")).unwrap();
    symlink(
        "/nix/store/kern-new",
        root.join("nix/store/sys-b/kernel-modules"),
    )
    .unwrap();
    let _ = std::fs::remove_file(root.join("run/current-system"));
    symlink("/nix/store/sys-a", root.join("run/booted-system")).unwrap();
    symlink("/nix/store/sys-b", root.join("run/current-system")).unwrap();

    let flake = setup_flake_dir("flake-check");
    let bin_dir = temp_dir("fake-nix-check");
    let recorded_tmp = bin_dir.join("tmp-path");
    let recorded_args = bin_dir.join("args");
    let new_lock = bin_dir.join("new.lock");
    std::fs::write(&new_lock, new_lock_all_json()).unwrap();
    let fake_nix = bin_dir.join("nix");
    write_fake_nix(
        &fake_nix,
        &format!(
            r#"printf '%s\n' "$@" > "{args}"
out=""
while [ "$#" -gt 0 ]; do
    if [ "$1" = "--output-lock-file" ]; then
        out="$2"
        shift 2
        continue
    fi
    shift
done
printf '%s' "$out" > "{tmp}"
cp "{new_lock}" "$out"
"#,
            args = recorded_args.display(),
            tmp = recorded_tmp.display(),
            new_lock = new_lock.display(),
        ),
    );

    let cfg = UpdateConfig {
        flake: flake.clone(),
        target: "homelab".into(),
        incus_ui_input: "incus-ui".into(),
        allow_reboot: true,
        reboot_note: Some("note".into()),
        link_wait: agent::updates::runner::LINK_WAIT,
        cleanup: Default::default(),
    };
    let ctx = update_ctx(root.clone(), Some(cfg), fake_nix);
    let data = unwrap_ok(link::handle(&ctx, 1, "host.update.check", json!({})).await);
    let res: UpdateCheckResult = serde_json::from_value(data).unwrap();

    assert!(res.configured);
    assert_eq!(res.flake.as_deref(), Some(flake.to_str().unwrap()));
    assert_eq!(res.target.as_deref(), Some("homelab"));
    assert_eq!(res.incus_ui_input.as_deref(), Some("incus-ui"));
    assert_eq!(res.current_system.as_deref(), Some("/nix/store/sys-b"));
    assert_eq!(res.booted_kernel.as_deref(), Some("/nix/store/kern-old"));
    assert_eq!(res.current_kernel.as_deref(), Some("/nix/store/kern-new"));
    assert!(res.reboot_needed);
    assert!(res.allow_reboot);
    assert_eq!(res.reboot_note.as_deref(), Some("note"));
    assert!(res.incus_ui_update);
    assert!(res.any_update);
    assert_eq!(res.inputs.len(), 2);
    assert!(res.checked_at > 0);

    // Real flake.lock on disk is completely unchanged.
    assert_eq!(
        std::fs::read_to_string(flake.join("flake.lock")).unwrap(),
        old_lock_json()
    );

    // Temp lock file and its parent dir were cleaned up.
    let tmp_path = PathBuf::from(std::fs::read_to_string(&recorded_tmp).unwrap());
    assert!(!tmp_path.exists(), "temp lock file leaked: {tmp_path:?}");
    assert!(
        !tmp_path.parent().unwrap().exists(),
        "temp lock dir leaked: {:?}",
        tmp_path.parent()
    );

    // Verify expected nix invocation.
    let args = std::fs::read_to_string(&recorded_args).unwrap();
    assert!(args.lines().any(|l| l == "flake"), "{args}");
    assert!(args.lines().any(|l| l == "update"), "{args}");
    assert!(args.lines().any(|l| l == "--flake"), "{args}");
    assert!(args.lines().any(|l| l == "--output-lock-file"), "{args}");

    for d in [root, flake, bin_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// What `host.update.check` says when nix runs `script`, whose `$out` is where
/// the new lock goes.
async fn checked_with(root: &Path, script: &str) -> AgentMsg {
    let flake = setup_flake_dir("flake-checked");
    let bin_dir = temp_dir("fake-nix-checked");
    let fake_nix = bin_dir.join("nix");
    let out = r#"while [ "$1" != --output-lock-file ]; do shift; done; out="$2""#;
    write_fake_nix(&fake_nix, &format!("{out}\n{script}\n"));
    let cfg = UpdateConfig {
        flake: flake.clone(),
        target: "homelab".into(),
        incus_ui_input: "incus-ui".into(),
        allow_reboot: true,
        reboot_note: None,
        link_wait: agent::updates::runner::LINK_WAIT,
        cleanup: Default::default(),
    };
    let ctx = update_ctx(root.to_owned(), Some(cfg), fake_nix);
    let reply = link::handle(&ctx, 1, "host.update.check", json!({})).await;
    for d in [flake, bin_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
    reply
}

/// Else the app offers updates that aren't there, again and again.
#[tokio::test]
async fn a_check_tells_which_input_has_an_update() {
    let root = fixture_root();
    let old: Value = serde_json::from_str(old_lock_json()).unwrap();
    let mut nixpkgs_only: Value = serde_json::from_str(new_lock_all_json()).unwrap();
    nixpkgs_only["nodes"]["incus-ui_2"] = old["nodes"]["incus-ui"].clone();
    for (script, incus_ui, any) in [
        (format!("echo '{nixpkgs_only}' > \"$out\""), false, true),
        (format!("echo '{old}' > \"$out\""), false, false),
        // Nix writes none when it has nothing to change.
        (String::new(), false, false),
    ] {
        let data = unwrap_ok(checked_with(&root, &script).await);
        let res: UpdateCheckResult = serde_json::from_value(data).unwrap();
        assert_eq!(
            (res.incus_ui_update, res.any_update),
            (incus_ui, any),
            "{script}"
        );
        assert_eq!(res.inputs.len(), 2, "{script}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_check_that_fails_says_what_nix_said() {
    let root = fixture_root();
    let script = "echo 'error: cannot reach the cache' >&2; exit 1";
    let AgentMsg::Res { ok, error, .. } = checked_with(&root, script).await else {
        panic!("not a reply");
    };
    let error = error.expect("an error");
    assert!(!ok);
    assert_eq!(error.code, "check_failed");
    assert!(
        error.message.contains("cannot reach the cache"),
        "{}",
        error.message
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// Only if both kernels are known and differ.
#[tokio::test]
async fn a_reboot_is_needed_only_for_another_kernel() {
    for (booted, current, needed) in [
        (Some("k1"), Some("k2"), true),
        (Some("k1"), Some("k1"), false),
        (None, Some("k1"), false),
        (Some("k1"), None, false),
    ] {
        let root = fixture_root();
        let _ = std::fs::remove_file(root.join("run/current-system"));
        for (system, kernel) in [("booted", booted), ("current", current)] {
            let store = format!("nix/store/sys-{system}");
            std::fs::create_dir_all(root.join(&store)).unwrap();
            let link = root.join(format!("run/{system}-system"));
            symlink(format!("/{store}"), link).unwrap();
            if let Some(kernel) = kernel {
                let link = root.join(store).join("kernel");
                symlink(format!("/nix/store/{kernel}"), link).unwrap();
            }
        }
        let data = unwrap_ok(checked_with(&root, "").await);
        assert_eq!(
            data["reboot_needed"], needed,
            "{booted:?}, {current:?}: {data}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}

/// A phone may need minutes for it.
#[tokio::test]
async fn a_check_may_take_five_minutes() {
    let root = fixture_root();
    let flake = setup_flake_dir("flake-slow-check");
    let bin_dir = temp_dir("fake-nix-slow-check");
    let nix = bin_dir.join("nix");
    write_fake_nix(&nix, "exec sleep 600\n");
    let cfg = UpdateConfig {
        flake: flake.clone(),
        target: "phone-1".into(),
        incus_ui_input: "incus-ui".into(),
        allow_reboot: false,
        reboot_note: None,
        link_wait: agent::updates::runner::LINK_WAIT,
        cleanup: Default::default(),
    };
    let ctx = update_ctx(root.clone(), Some(cfg), nix);

    // With nothing else to do, the paused clock jumps to the timeout.
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let reply = link::handle(&ctx, 1, "host.update.check", json!({})).await;
    let waited = started.elapsed().as_secs();
    let AgentMsg::Res { error: Some(e), .. } = reply else {
        panic!("{reply:?}");
    };
    assert_eq!(waited, 300);
    assert_eq!(e.message, "nix timed out after 5 min");

    for d in [root, flake, bin_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// Else the hub's `timeout` hides what the agent has to say about its own.
#[test]
fn the_hub_waits_longer_than_the_agent_works() {
    let hub = server::updates::UpdateTiming::default();
    assert!(hub.check_timeout > agent::updates::CHECK_TIMEOUT);
    assert!(hub.preview_timeout > agent::updates::PREVIEW_TIMEOUT);
}

#[tokio::test]
async fn check_unconfigured_returns_configured_false() {
    let root = fixture_root();
    // Same kernel on booted and current => reboot_needed = false.
    symlink("/nix/store/kern-same", root.join("run/booted-system")).unwrap();
    let bin_dir = temp_dir("fake-nix-unused");
    let marker = bin_dir.join("called");
    let fake_nix = bin_dir.join("nix");
    write_executable(
        &fake_nix,
        &format!("#!/bin/sh\ntouch \"{}\"\nexit 1\n", marker.display()),
    );

    let ctx = update_ctx(root.clone(), None, fake_nix);
    let data = unwrap_ok(link::handle(&ctx, 2, "host.update.check", json!({})).await);
    let res: UpdateCheckResult = serde_json::from_value(data).unwrap();

    assert!(!res.configured);
    assert_eq!(res.flake, None);
    assert_eq!(res.target, None);
    assert_eq!(res.incus_ui_input, None);
    assert_eq!(
        res.current_system.as_deref(),
        Some("/nix/store/abc-nixos-system")
    );
    assert!(!res.reboot_needed);
    assert!(!res.allow_reboot);
    assert_eq!(res.reboot_note, None);
    assert!(res.inputs.is_empty());
    assert!(!res.incus_ui_update);
    assert!(!res.any_update);
    assert!(res.checked_at > 0);
    assert!(
        !marker.exists(),
        "nix must not be invoked when unconfigured"
    );

    for d in [root, bin_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[tokio::test]
async fn preview_runs_dry_run_with_reference_lock_and_cleans_temp_file() {
    let root = fixture_root();
    let flake = setup_flake_dir("flake-preview");
    let bin_dir = temp_dir("fake-nix-preview");
    let log_file = bin_dir.join("calls.log");
    let tmp_file = bin_dir.join("tmp-path");
    let lock_ui = bin_dir.join("ui.lock");
    std::fs::write(&lock_ui, new_lock_incus_ui_only_json()).unwrap();
    let fake_nix = bin_dir.join("nix");
    write_fake_nix(
        &fake_nix,
        &format!(
            r#"printf '%s\n---\n' "$*" >> "{log}"
if [ "$1" = "flake" ] && [ "$2" = "update" ]; then
    out=""
    prev=""
    for arg in "$@"; do
        if [ "$prev" = "--output-lock-file" ]; then
            out="$arg"
        fi
        prev="$arg"
    done
    printf '%s' "$out" > "{tmp}"
    cp "{lock_ui}" "$out"
    exit 0
fi
if [ "$1" = "build" ]; then
    ref=""
    prev=""
    for arg in "$@"; do
        if [ "$prev" = "--reference-lock-file" ]; then
            ref="$arg"
        fi
        prev="$arg"
    done
    expected="$(cat "{tmp}")"
    if [ "$ref" != "$expected" ]; then
        echo "reference lock mismatch: $ref != $expected" >&2
        exit 2
    fi
    cat >&2 <<'EOF'
this derivation will be built:
  /nix/store/0123456789abcdfghijklmnpqrsvwxyz-incus-ui-agent-0.1.0.drv
these 2 paths will be fetched (2.50 MiB download, 10.00 MiB unpacked):
  /nix/store/0123456789abcdfghijklmnpqrsvwxyz-pkg-a-1.0
  /nix/store/zyxwvrsqpnmkljihgfdcbarqponm1234-pkg-b-2.0
EOF
    exit 0
fi
echo "unexpected nix command: $*" >&2
exit 1
"#,
            log = log_file.display(),
            tmp = tmp_file.display(),
            lock_ui = lock_ui.display(),
        ),
    );

    let cfg = UpdateConfig {
        flake: flake.clone(),
        target: "phone-1".into(),
        incus_ui_input: "incus-ui".into(),
        allow_reboot: false,
        reboot_note: None,
        link_wait: agent::updates::runner::LINK_WAIT,
        cleanup: Default::default(),
    };
    let ctx = update_ctx(root.clone(), Some(cfg), fake_nix);
    let data =
        unwrap_ok(link::handle(&ctx, 3, "host.update.preview", json!({"scope": "incus_ui"})).await);
    let res: UpdatePreviewResult = serde_json::from_value(data).unwrap();

    assert_eq!(res.scope, UpdateScope::IncusUi);
    assert_eq!(res.to_build, vec!["incus-ui-agent-0.1.0"]);
    assert_eq!(res.to_fetch, vec!["pkg-a-1.0", "pkg-b-2.0"]);
    assert_eq!(res.download_size.as_deref(), Some("2.50 MiB"));
    assert_eq!(res.unpacked_size.as_deref(), Some("10.00 MiB"));
    assert!(res.raw_output.contains("this derivation will be built:"));
    assert_eq!(
        res.inputs
            .iter()
            .filter(|i| i.update_available)
            .map(|i| i.name.as_str())
            .collect::<Vec<_>>(),
        vec!["incus-ui"]
    );

    let calls = std::fs::read_to_string(&log_file).unwrap();
    let sections: Vec<&str> = calls.split("\n---\n").collect();
    assert!(
        sections[0].contains("-- incus-ui"),
        "expected `-- incus-ui` separator in update args: {}",
        sections[0]
    );
    assert!(
        sections[1].contains(&format!(
            "{}#nixosConfigurations.phone-1.config.system.build.toplevel",
            flake.display()
        )),
        "unexpected build installable: {}",
        sections[1]
    );
    assert!(
        sections[1].contains("--no-write-lock-file"),
        "{}",
        sections[1]
    );
    assert!(sections[1].contains("--dry-run"), "{}", sections[1]);

    // Real flake.lock untouched and temp file/dir cleaned up.
    assert_eq!(
        std::fs::read_to_string(flake.join("flake.lock")).unwrap(),
        old_lock_json()
    );
    let tmp_path = PathBuf::from(std::fs::read_to_string(&tmp_file).unwrap());
    assert!(!tmp_path.exists());
    assert!(!tmp_path.parent().unwrap().exists());

    for d in [root, flake, bin_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[tokio::test]
async fn preview_unconfigured_returns_not_configured() {
    let root = fixture_root();
    let ctx = update_ctx(root.clone(), None, PathBuf::from("/nonexistent/nix"));
    let code = unwrap_err_code(
        link::handle(&ctx, 4, "host.update.preview", json!({"scope": "incus_ui"})).await,
    );
    assert_eq!(code, "not_configured");
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn preview_all_omits_input_cleans_on_failure_and_rejects_concurrent() {
    let root = fixture_root();
    let flake = setup_flake_dir("flake-preview-edge");
    let bin_dir = temp_dir("fake-nix-preview-edge");
    let log_file = bin_dir.join("calls.log");
    let tmp_file = bin_dir.join("tmp-path");
    let started = bin_dir.join("started");
    let release = bin_dir.join("release");
    let lock_all = bin_dir.join("all.lock");
    std::fs::write(&lock_all, new_lock_all_json()).unwrap();

    // Case 1: scope="all" fails during build; temp dir must still be removed.
    let fail_nix = bin_dir.join("nix-fail");
    write_fake_nix(
        &fail_nix,
        &format!(
            r#"printf '%s\n---\n' "$*" >> "{log}"
if [ "$1" = "flake" ] && [ "$2" = "update" ]; then
    out=""
    prev=""
    for arg in "$@"; do
        if [ "$prev" = "--output-lock-file" ]; then out="$arg"; fi
        prev="$arg"
    done
    printf '%s' "$out" > "{tmp}"
    cp "{lock_all}" "$out"
    exit 0
fi
echo "evaluation failed" >&2
exit 1
"#,
            log = log_file.display(),
            tmp = tmp_file.display(),
            lock_all = lock_all.display(),
        ),
    );
    let cfg = UpdateConfig {
        flake: flake.clone(),
        target: "homelab".into(),
        incus_ui_input: "incus-ui".into(),
        allow_reboot: false,
        reboot_note: None,
        link_wait: agent::updates::runner::LINK_WAIT,
        cleanup: Default::default(),
    };
    let ctx_fail = update_ctx(root.clone(), Some(cfg.clone()), fail_nix);
    let code = unwrap_err_code(
        link::handle(&ctx_fail, 5, "host.update.preview", json!({"scope": "all"})).await,
    );
    assert_eq!(code, "preview_failed");
    let calls = std::fs::read_to_string(&log_file).unwrap();
    let update_call = calls.split("\n---\n").next().unwrap();
    assert!(
        !update_call.contains(" -- "),
        "scope=all must not pass an input name: {update_call}"
    );
    let tmp_path = PathBuf::from(std::fs::read_to_string(&tmp_file).unwrap());
    assert!(!tmp_path.exists());
    assert!(!tmp_path.parent().unwrap().exists());
    assert_eq!(
        std::fs::read_to_string(flake.join("flake.lock")).unwrap(),
        old_lock_json()
    );

    // Case 2: second preview while first is running returns `busy`.
    let slow_nix = bin_dir.join("nix-slow");
    write_fake_nix(
        &slow_nix,
        &format!(
            r#"if [ "$1" = "flake" ] && [ "$2" = "update" ]; then
    touch "{started}"
    while [ ! -e "{release}" ]; do sleep 0.02; done
    out=""
    prev=""
    for arg in "$@"; do
        if [ "$prev" = "--output-lock-file" ]; then out="$arg"; fi
        prev="$arg"
    done
    cp "{lock_all}" "$out"
    exit 0
fi
exit 0
"#,
            started = started.display(),
            release = release.display(),
            lock_all = lock_all.display(),
        ),
    );
    let ctx_slow = update_ctx(root.clone(), Some(cfg), slow_nix);
    let ctx_first = ctx_slow.clone();
    let first = tokio::spawn(async move {
        link::handle(
            &ctx_first,
            6,
            "host.update.preview",
            json!({"scope": "all"}),
        )
        .await
    });
    for _ in 0..200 {
        if started.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(started.exists(), "first preview never started");
    let busy_code = unwrap_err_code(
        link::handle(&ctx_slow, 7, "host.update.preview", json!({"scope": "all"})).await,
    );
    assert_eq!(busy_code, "busy");
    std::fs::write(&release, "").unwrap();
    let _ = unwrap_ok(first.await.unwrap());

    for d in [root, flake, bin_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[tokio::test]
async fn generations_rpc_works_even_when_unconfigured() {
    let root = fixture_root();
    let profiles = root.join("nix/var/nix/profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    symlink("/nix/store/gen-5", profiles.join("system-5-link")).unwrap();
    symlink("system-5-link", profiles.join("system")).unwrap();

    let ctx = update_ctx(root.clone(), None, PathBuf::from("/nonexistent/nix"));
    let data = unwrap_ok(link::handle(&ctx, 8, "host.generations", json!({})).await);
    let gens: Vec<agent::updates::Generation> = serde_json::from_value(data).unwrap();
    assert_eq!(gens.len(), 1);
    assert_eq!(gens[0].number, 5);
    assert!(gens[0].current);
    let _ = std::fs::remove_dir_all(root);
}
