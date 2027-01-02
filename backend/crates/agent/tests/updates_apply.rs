//! Integration tests for detached `apply-update`, `host.update.start`,
//! `host.update.status`, `host.rollback`, `host.reboot`, and active-run gating.

use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent::host_shell::HostShell;
use agent::incus::Incus;
use agent::link::{self, Ctx, UpdateConfig};
use agent::updates::{
    ApplyArgs, RunKind, RunState, RunStatus, StatusReply, ToolBins, UpdateScope, Updates, runner,
};
use protocol::AgentMsg;
use serde_json::{Value, json};

mod common;
use common::{
    fixture_root, temp_dir, write_executable, write_fake_nix, write_fake_systemctl,
    write_fake_systemd_run,
};

fn agent_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_incus-ui-agent"))
}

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

fn new_lock_json() -> &'static str {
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

fn setup_flake_dir(tag: &str) -> PathBuf {
    let flake = temp_dir(tag);
    std::fs::write(flake.join("flake.nix"), "{ }\n").unwrap();
    std::fs::write(flake.join("flake.lock"), old_lock_json()).unwrap();
    flake
}

fn apply_ctx(
    root: PathBuf,
    state_dir: PathBuf,
    update: Option<UpdateConfig>,
    bin_dir: &Path,
) -> Arc<Ctx> {
    let tools = ToolBins {
        nix: bin_dir.join("nix"),
        nix_env: bin_dir.join("nix-env"),
        systemd_run: bin_dir.join("systemd-run"),
        systemctl: bin_dir.join("systemctl"),
    };
    Arc::new(Ctx {
        incus: Incus::new("/nonexistent"),
        root,
        host_shell: HostShell {
            program: "/nonexistent".into(),
            args: vec![],
            user: "nobody".into(),
        },
        sftp_server: None,
        state_dir,
        update,
        is_hub_host: false,
        updates: Updates::with_tools(tools).with_self_exe(agent_exe()),
        pulse: agent::pulse::Pulse::default(),
    })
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

async fn wait_for_finish(ctx: &Arc<Ctx>, run_id: &str) -> StatusReply {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let data = unwrap_ok(
            link::handle(
                ctx,
                99,
                "host.update.status",
                json!({ "run_id": run_id, "log_offset": 0, "max_bytes": 65536 }),
            )
            .await,
        );
        let status: StatusReply = serde_json::from_value(data).unwrap();
        if let Some(run) = &status.run
            && run.state != RunState::Running
        {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for run {run_id}; last status: {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn make_store_system(store_dir: &Path, name: &str, switch_log: &Path, root: &Path) -> PathBuf {
    let sys = store_dir.join(name);
    let bin = sys.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    write_executable(
        &bin.join("switch-to-configuration"),
        &format!(
            r#"#!/bin/sh
set -eu
echo "switch-to-configuration: $*"
echo "{name}:$*" >> "{switch_log}"
ln -sfn "{sys}" "{root}/run/current-system"
"#,
            name = name,
            switch_log = switch_log.display(),
            sys = sys.display(),
            root = root.display(),
        ),
    );
    sys
}

#[tokio::test]
async fn failed_build_leaves_flake_lock_untouched_and_marks_failed() {
    let root = fixture_root();
    let state_dir = temp_dir("state-fail");
    let flake = setup_flake_dir("flake-fail");
    let bin_dir = temp_dir("bin-fail");
    let tmp_lock_record = bin_dir.join("tmp-lock");
    let new_lock = bin_dir.join("new.lock");
    std::fs::write(&new_lock, new_lock_json()).unwrap();
    let switch_log = bin_dir.join("switch.log");
    let systemd_log = bin_dir.join("systemd-run.log");
    let unit_state = bin_dir.join("unit-state");
    let reboot_log = bin_dir.join("reboot.log");

    write_fake_systemd_run(&bin_dir, &systemd_log);
    write_fake_systemctl(&bin_dir, &unit_state, &reboot_log);
    write_executable(
        &bin_dir.join("nix-env"),
        &format!(
            "#!/bin/sh\necho unexpected >> \"{}\"\nexit 9\n",
            switch_log.display()
        ),
    );
    write_fake_nix(
        &bin_dir.join("nix"),
        &format!(
            r#"if [ "$1" = "flake" ] && [ "$2" = "update" ]; then
    out=""
    prev=""
    for arg in "$@"; do
        if [ "$prev" = "--output-lock-file" ]; then out="$arg"; fi
        prev="$arg"
    done
    printf '%s' "$out" > "{tmp_lock_record}"
    cp "{new_lock}" "$out"
    echo "updated temp lock"
    exit 0
fi
if [ "$1" = "build" ]; then
    echo "error: builder failed for homelab" >&2
    exit 42
fi
echo "unexpected nix call: $*" >&2
exit 1
"#,
            tmp_lock_record = tmp_lock_record.display(),
            new_lock = new_lock.display(),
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
    let ctx = apply_ctx(root.clone(), state_dir.clone(), Some(cfg), &bin_dir);

    let start_data = unwrap_ok(
        link::handle(
            &ctx,
            1,
            "host.update.start",
            json!({ "run_id": "run-fail-1", "scope": "incus_ui" }),
        )
        .await,
    );
    assert_eq!(start_data["run_id"], "run-fail-1");

    let status = wait_for_finish(&ctx, "run-fail-1").await;
    let run = status.run.expect("run status present");
    assert_eq!(run.run_id, "run-fail-1");
    assert_eq!(run.kind, RunKind::Update);
    assert_eq!(run.scope, Some(UpdateScope::IncusUi));
    assert_eq!(run.state, RunState::Failed, "run={run:?}");
    assert_eq!(
        run.exit_code,
        Some(42),
        "run={run:?} log={}",
        status.log_chunk
    );
    assert!(run.finished_at.is_some());
    assert_eq!(
        run.previous_system.as_deref(),
        Some("/nix/store/abc-nixos-system")
    );
    assert!(
        run.error
            .as_deref()
            .unwrap_or_default()
            .contains("nix build"),
        "unexpected error: {:?}",
        run.error
    );
    assert!(status.log_chunk.contains("builder failed for homelab"));

    // flake.lock must be byte-for-byte untouched.
    assert_eq!(
        std::fs::read_to_string(flake.join("flake.lock")).unwrap(),
        old_lock_json()
    );
    // Temp lock file and its parent directory must be removed.
    let tmp_path = PathBuf::from(std::fs::read_to_string(&tmp_lock_record).unwrap());
    assert!(!tmp_path.exists(), "temp lock leaked: {tmp_path:?}");
    assert!(!tmp_path.parent().unwrap().exists());
    // Active marker cleared and nix-env/switch never ran.
    assert!(!state_dir.join("updates/active").exists());
    assert!(!switch_log.exists());

    // Hidden subcommand must not appear in `--help`.
    let help = Command::new(agent_exe()).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(!help_text.contains("apply-update"), "{help_text}");

    for d in [root, state_dir, flake, bin_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[tokio::test]
async fn successful_update_logs_diff_closures_replaces_lock_and_switches() {
    let root = fixture_root();
    let state_dir = temp_dir("state-ok");
    let flake = setup_flake_dir("flake-ok");
    let bin_dir = temp_dir("bin-ok");
    let store_dir = temp_dir("store-ok");
    let switch_log = bin_dir.join("switch.log");
    let nix_log = bin_dir.join("nix.log");
    let nix_env_log = bin_dir.join("nix-env.log");
    let systemd_log = bin_dir.join("systemd-run.log");
    let unit_state = bin_dir.join("unit-state");
    let reboot_log = bin_dir.join("reboot.log");
    let new_lock = bin_dir.join("new.lock");
    std::fs::write(&new_lock, new_lock_json()).unwrap();
    let new_sys = make_store_system(&store_dir, "new-system-1", &switch_log, &root);

    // Ensure flake.lock mode (0o644) is preserved on atomic replace.
    std::fs::set_permissions(
        flake.join("flake.lock"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();

    write_fake_systemd_run(&bin_dir, &systemd_log);
    write_fake_systemctl(&bin_dir, &unit_state, &reboot_log);
    write_executable(
        &bin_dir.join("nix-env"),
        &format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$*\" >> \"{}\"\necho \"nix-env: $*\"\n",
            nix_env_log.display()
        ),
    );
    write_fake_nix(
        &bin_dir.join("nix"),
        &format!(
            r#"printf '%s\n---\n' "$*" >> "{nix_log}"
if [ "$1" = "flake" ] && [ "$2" = "update" ]; then
    out=""
    prev=""
    for arg in "$@"; do
        if [ "$prev" = "--output-lock-file" ]; then out="$arg"; fi
        prev="$arg"
    done
    cp "{new_lock}" "$out"
    exit 0
fi
if [ "$1" = "build" ]; then
    ref=""
    prev=""
    for arg in "$@"; do
        if [ "$prev" = "--reference-lock-file" ]; then ref="$arg"; fi
        prev="$arg"
    done
    if [ ! -f "$ref" ]; then
        echo "missing reference lock: $ref" >&2
        exit 2
    fi
    echo "building derivation..." >&2
    printf '%s\n' "{new_sys}"
    exit 0
fi
if [ "$1" = "store" ] && [ "$2" = "diff-closures" ]; then
    echo "incus-ui-agent: 0.1.0 -> 0.2.0"
    exit 0
fi
echo "unexpected nix command: $*" >&2
exit 1
"#,
            nix_log = nix_log.display(),
            new_lock = new_lock.display(),
            new_sys = new_sys.display(),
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
    let ctx = apply_ctx(root.clone(), state_dir.clone(), Some(cfg.clone()), &bin_dir);

    let start_data = unwrap_ok(
        link::handle(
            &ctx,
            2,
            "host.update.start",
            json!({ "run_id": "run-ok-1", "scope": "incus_ui" }),
        )
        .await,
    );
    assert_eq!(start_data["run_id"], "run-ok-1");

    let status = wait_for_finish(&ctx, "run-ok-1").await;
    let run = status.run.expect("run status present");
    assert_eq!(
        run.state,
        RunState::Succeeded,
        "run={run:?} log={}",
        status.log_chunk
    );
    assert_eq!(run.exit_code, Some(0));
    assert_eq!(run.error, None);
    assert_eq!(
        run.target_system.as_deref(),
        Some(new_sys.to_str().unwrap())
    );
    assert_eq!(
        status.current_system.as_deref(),
        Some(new_sys.to_str().unwrap())
    );
    assert!(status.log_chunk.contains("incus-ui-agent: 0.1.0 -> 0.2.0"));
    assert!(status.log_chunk.contains("building derivation..."));
    assert!(status.log_chunk.contains("switch-to-configuration: switch"));

    // Verify systemd-run flags.
    let sd_args = std::fs::read_to_string(&systemd_log).unwrap();
    assert!(
        sd_args.contains("--unit=incus-ui-update-run-ok-1"),
        "{sd_args}"
    );
    assert!(sd_args.contains("--collect"), "{sd_args}");
    assert!(sd_args.contains("--no-block"), "{sd_args}");
    // An OOM-killed nix must not take the updater with it.
    assert!(
        sd_args.contains("--property=OOMPolicy=continue"),
        "{sd_args}"
    );
    // The unit doesn't inherit it, and finds `nix`, `nix-env` and `git` there.
    let path = std::env::var("PATH").unwrap();
    assert!(
        sd_args.contains(&format!("--setenv=PATH={path} -- ")),
        "{sd_args}"
    );

    // Verify `--` separator in nix flake update and nix build.
    let nix_calls = std::fs::read_to_string(&nix_log).unwrap();
    assert!(nix_calls.contains("-- incus-ui"), "{nix_calls}");
    assert!(
        nix_calls.contains(&format!(
            "-- {}#nixosConfigurations.phone-1.config.system.build.toplevel",
            flake.display()
        )),
        "{nix_calls}"
    );
    assert!(nix_calls.contains("--no-write-lock-file"), "{nix_calls}");
    assert!(!nix_calls.contains("--no-link"), "{nix_calls}");
    assert!(nix_calls.contains("--print-out-paths"), "{nix_calls}");

    // Verify flake.lock was replaced with new_lock_json and kept readable mode.
    assert_eq!(
        std::fs::read_to_string(flake.join("flake.lock")).unwrap(),
        new_lock_json()
    );
    let mode = std::fs::metadata(flake.join("flake.lock"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o644);

    // Verify nix-env --set and switch-to-configuration ran.
    let nix_env_calls = std::fs::read_to_string(&nix_env_log).unwrap();
    assert!(
        nix_env_calls.contains(&format!(
            "-p {}/nix/var/nix/profiles/system --set {}",
            root.display(),
            new_sys.display()
        )),
        "{nix_env_calls}"
    );
    assert_eq!(
        std::fs::read_to_string(&switch_log).unwrap().trim(),
        "new-system-1:switch"
    );
    assert!(!state_dir.join("updates/active").exists());

    // Also verify no-change update (nix flake update exits 0 without writing tmp lock).
    write_fake_nix(
        &bin_dir.join("nix"),
        &format!(
            r#"if [ "$1" = "flake" ] && [ "$2" = "update" ]; then
    exit 0
fi
if [ "$1" = "build" ]; then
    ref=""
    prev=""
    for arg in "$@"; do
        if [ "$prev" = "--reference-lock-file" ]; then ref="$arg"; fi
        prev="$arg"
    done
    test -f "$ref"
    printf '%s\n' "{new_sys}"
    exit 0
fi
if [ "$1" = "store" ] && [ "$2" = "diff-closures" ]; then
    exit 1
fi
exit 1
"#,
            new_sys = new_sys.display(),
        ),
    );
    let _ = unwrap_ok(
        link::handle(
            &ctx,
            3,
            "host.update.start",
            json!({ "run_id": "run-noop-2", "scope": "all" }),
        )
        .await,
    );
    let noop_status = wait_for_finish(&ctx, "run-noop-2").await;
    assert_eq!(noop_status.run.unwrap().state, RunState::Succeeded);

    // Unconfigured host refuses host.update.start.
    let uncfg_ctx = apply_ctx(root.clone(), state_dir.clone(), None, &bin_dir);
    let code = unwrap_err_code(
        link::handle(
            &uncfg_ctx,
            4,
            "host.update.start",
            json!({ "run_id": "run-nope", "scope": "all" }),
        )
        .await,
    );
    assert_eq!(code, "not_configured");

    // Invalid run_id rejected.
    let long_id = "a".repeat(65);
    for bad in ["", "../escape", "bad id", "a/b", long_id.as_str()] {
        let code = unwrap_err_code(
            link::handle(
                &ctx,
                5,
                "host.update.start",
                json!({ "run_id": bad, "scope": "all" }),
            )
            .await,
        );
        assert_eq!(code, "bad_args", "expected bad_args for run_id={bad:?}");
    }

    for d in [root, state_dir, flake, bin_dir, store_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[tokio::test]
async fn rollback_switches_to_chosen_or_previous_generation() {
    let root = fixture_root();
    let state_dir = temp_dir("state-rb");
    let flake = setup_flake_dir("flake-rb");
    let bin_dir = temp_dir("bin-rb");
    let store_dir = temp_dir("store-rb");
    let switch_log = bin_dir.join("switch.log");
    let nix_env_log = bin_dir.join("nix-env.log");
    let systemd_log = bin_dir.join("systemd-run.log");
    let unit_state = bin_dir.join("unit-state");
    let reboot_log = bin_dir.join("reboot.log");

    let sys1 = make_store_system(&store_dir, "sys-gen-1", &switch_log, &root);
    let sys2 = make_store_system(&store_dir, "sys-gen-2", &switch_log, &root);
    let sys3 = make_store_system(&store_dir, "sys-gen-3", &switch_log, &root);

    let profiles = root.join("nix/var/nix/profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    symlink(&sys1, profiles.join("system-1-link")).unwrap();
    symlink(&sys2, profiles.join("system-2-link")).unwrap();
    symlink(&sys3, profiles.join("system-3-link")).unwrap();
    symlink("system-3-link", profiles.join("system")).unwrap();

    write_fake_systemd_run(&bin_dir, &systemd_log);
    write_fake_systemctl(&bin_dir, &unit_state, &reboot_log);
    write_executable(
        &bin_dir.join("nix-env"),
        &format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$*\" >> \"{}\"\necho \"nix-env: $*\"\n",
            nix_env_log.display()
        ),
    );
    write_executable(&bin_dir.join("nix"), "#!/bin/sh\nexit 1\n");

    let cfg = UpdateConfig {
        flake: flake.clone(),
        target: "homelab".into(),
        incus_ui_input: "incus-ui".into(),
        allow_reboot: false,
        reboot_note: None,
        link_wait: agent::updates::runner::LINK_WAIT,
        cleanup: Default::default(),
    };
    let ctx = apply_ctx(root.clone(), state_dir.clone(), Some(cfg), &bin_dir);

    // Unconfigured refused.
    let uncfg_ctx = apply_ctx(root.clone(), state_dir.clone(), None, &bin_dir);
    assert_eq!(
        unwrap_err_code(
            link::handle(&uncfg_ctx, 1, "host.rollback", json!({ "run_id": "rb-0" })).await
        ),
        "not_configured"
    );

    // Missing generation refused.
    assert_eq!(
        unwrap_err_code(
            link::handle(
                &ctx,
                2,
                "host.rollback",
                json!({ "run_id": "rb-missing", "generation": 99 })
            )
            .await
        ),
        "not_found"
    );

    // Omitting generation picks highest non-current generation (2).
    let prev_reply =
        unwrap_ok(link::handle(&ctx, 3, "host.rollback", json!({ "run_id": "rb-prev" })).await);
    assert_eq!(prev_reply["run_id"], "rb-prev");
    assert_eq!(prev_reply["target_generation"], 2);
    assert_eq!(prev_reply["target_system"], sys2.to_str().unwrap());

    let prev_status = wait_for_finish(&ctx, "rb-prev").await;
    let prev_run = prev_status.run.unwrap();
    assert_eq!(prev_run.kind, RunKind::Rollback);
    assert_eq!(prev_run.scope, None);
    assert_eq!(
        prev_run.state,
        RunState::Succeeded,
        "run={prev_run:?} log={}",
        prev_status.log_chunk
    );
    assert_eq!(
        prev_run.target_system.as_deref(),
        Some(sys2.to_str().unwrap())
    );

    // Explicit generation 1 switches to gen 1.
    let chosen_reply = unwrap_ok(
        link::handle(
            &ctx,
            4,
            "host.rollback",
            json!({ "run_id": "rb-1", "generation": 1 }),
        )
        .await,
    );
    assert_eq!(chosen_reply["target_generation"], 1);
    assert_eq!(chosen_reply["target_system"], sys1.to_str().unwrap());

    let chosen_status = wait_for_finish(&ctx, "rb-1").await;
    assert_eq!(
        chosen_status.run.as_ref().unwrap().state,
        RunState::Succeeded,
        "status={chosen_status:?}"
    );

    let nix_env_calls = std::fs::read_to_string(&nix_env_log).unwrap();
    assert!(
        nix_env_calls.contains(&format!(
            "-p {}/nix/var/nix/profiles/system --switch-generation 2",
            root.display()
        )),
        "{nix_env_calls}"
    );
    assert!(
        nix_env_calls.contains(&format!(
            "-p {}/nix/var/nix/profiles/system --switch-generation 1",
            root.display()
        )),
        "{nix_env_calls}"
    );
    let switches = std::fs::read_to_string(&switch_log).unwrap();
    assert!(switches.contains("sys-gen-2:switch"), "{switches}");
    assert!(switches.contains("sys-gen-1:switch"), "{switches}");

    for d in [root, state_dir, flake, bin_dir, store_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[tokio::test]
async fn status_tails_log_by_offset_and_reports_live_system_without_restart() {
    let root = fixture_root();
    let state_dir = temp_dir("state-tail");
    let bin_dir = temp_dir("bin-tail");
    let updates_dir = state_dir.join("updates");
    std::fs::create_dir_all(&updates_dir).unwrap();

    // Seed a finished run and a multi-byte UTF-8 log.
    let run = RunStatus {
        run_id: "tail-1".into(),
        kind: RunKind::Update,
        scope: Some(UpdateScope::IncusUi),
        state: RunState::Succeeded,
        started_at: 1000,
        finished_at: Some(1005),
        previous_system: Some("/nix/store/old".into()),
        target_system: Some("/nix/store/new".into()),
        exit_code: Some(0),
        error: None,
        lost_hub: false,
        deleted: Vec::new(),
        freed: None,
        automatic: false,
    };
    std::fs::write(
        updates_dir.join("tail-1.json"),
        serde_json::to_string(&run).unwrap(),
    )
    .unwrap();
    let log_path = updates_dir.join("tail-1.log");
    let part1 = "abé"; // 4 bytes: 'a' (1), 'b' (1), 'é' (2)
    std::fs::write(&log_path, part1).unwrap();

    let ctx = apply_ctx(root.clone(), state_dir.clone(), None, &bin_dir);

    // max_bytes=3 splits inside 'é'; must return only "ab" with next_offset=2 and truncated=true.
    let s1: StatusReply = serde_json::from_value(unwrap_ok(
        link::handle(
            &ctx,
            1,
            "host.update.status",
            json!({ "run_id": "tail-1", "log_offset": 0, "max_bytes": 3 }),
        )
        .await,
    ))
    .unwrap();
    assert_eq!(s1.log_chunk, "ab");
    assert_eq!(s1.next_offset, 2);
    assert!(s1.truncated);

    // Continue from next_offset=2.
    let s2: StatusReply = serde_json::from_value(unwrap_ok(
        link::handle(
            &ctx,
            2,
            "host.update.status",
            json!({ "run_id": "tail-1", "log_offset": 2, "max_bytes": 64 }),
        )
        .await,
    ))
    .unwrap();
    assert_eq!(s2.log_chunk, "é");
    assert_eq!(s2.next_offset, 4);
    assert!(!s2.truncated);

    // Append more log bytes and tail again from offset 4.
    std::fs::write(&log_path, format!("{part1}\nmore output")).unwrap();
    let s3: StatusReply = serde_json::from_value(unwrap_ok(
        link::handle(&ctx, 3, "host.update.status", json!({ "log_offset": 4 })).await,
    ))
    .unwrap();
    assert_eq!(s3.run.as_ref().map(|r| r.run_id.as_str()), Some("tail-1"));
    assert_eq!(s3.log_chunk, "\nmore output");
    assert_eq!(s3.next_offset, 16);
    assert!(!s3.truncated);

    // Large log is capped at 262144 bytes per call.
    std::fs::write(&log_path, vec![b'x'; 270_000]).unwrap();
    let capped: StatusReply = serde_json::from_value(unwrap_ok(
        link::handle(
            &ctx,
            4,
            "host.update.status",
            json!({ "run_id": "tail-1", "log_offset": 0, "max_bytes": 999_999 }),
        )
        .await,
    ))
    .unwrap();
    assert_eq!(capped.log_chunk.len(), 262_144);
    assert_eq!(capped.next_offset, 262_144);
    assert!(capped.truncated);

    // Update live symlinks under `root` without restarting or recreating `ctx`.
    std::fs::create_dir_all(root.join("nix/store/sys-old")).unwrap();
    std::fs::create_dir_all(root.join("nix/store/sys-new")).unwrap();
    symlink("/nix/store/k-old", root.join("nix/store/sys-old/kernel")).unwrap();
    symlink(
        "/nix/store/km-new",
        root.join("nix/store/sys-new/kernel-modules"),
    )
    .unwrap();
    let _ = std::fs::remove_file(root.join("run/current-system"));
    symlink("/nix/store/sys-old", root.join("run/booted-system")).unwrap();
    symlink("/nix/store/sys-new", root.join("run/current-system")).unwrap();

    let live: StatusReply = serde_json::from_value(unwrap_ok(
        link::handle(&ctx, 5, "host.update.status", json!({ "run_id": "tail-1" })).await,
    ))
    .unwrap();
    assert_eq!(live.current_system.as_deref(), Some("/nix/store/sys-new"));
    assert_eq!(live.booted_kernel.as_deref(), Some("/nix/store/k-old"));
    assert_eq!(live.current_kernel.as_deref(), Some("/nix/store/km-new"));

    for d in [root, state_dir, bin_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[tokio::test]
async fn concurrent_start_returns_busy_and_stale_active_reconciles_to_failed() {
    let root = fixture_root();
    let state_dir = temp_dir("state-busy");
    let flake = setup_flake_dir("flake-busy");
    let bin_dir = temp_dir("bin-busy");
    let unit_state = bin_dir.join("unit-state");
    let systemd_log = bin_dir.join("systemd-run.log");
    let reboot_log = bin_dir.join("reboot.log");
    std::fs::write(&unit_state, "activating").unwrap();

    write_fake_systemd_run(&bin_dir, &systemd_log);
    write_fake_systemctl(&bin_dir, &unit_state, &reboot_log);
    write_executable(&bin_dir.join("nix"), "#!/bin/sh\nexit 1\n");
    write_executable(&bin_dir.join("nix-env"), "#!/bin/sh\nexit 1\n");

    let updates_dir = state_dir.join("updates");
    std::fs::create_dir_all(&updates_dir).unwrap();
    let active_run = RunStatus {
        run_id: "active-1".into(),
        kind: RunKind::Update,
        scope: Some(UpdateScope::All),
        state: RunState::Running,
        started_at: 1000,
        finished_at: None,
        previous_system: Some("/nix/store/abc-nixos-system".into()),
        target_system: None,
        exit_code: None,
        error: None,
        lost_hub: false,
        deleted: Vec::new(),
        freed: None,
        automatic: false,
    };
    std::fs::write(
        updates_dir.join("active-1.json"),
        serde_json::to_string(&active_run).unwrap(),
    )
    .unwrap();
    std::fs::write(updates_dir.join("active"), "active-1").unwrap();

    let cfg = UpdateConfig {
        flake: flake.clone(),
        target: "homelab".into(),
        incus_ui_input: "incus-ui".into(),
        allow_reboot: true,
        reboot_note: None,
        link_wait: agent::updates::runner::LINK_WAIT,
        cleanup: Default::default(),
    };
    let ctx = apply_ctx(root.clone(), state_dir.clone(), Some(cfg), &bin_dir);

    // While systemd unit reports `activating`, start/rollback/preview/reboot return `busy`.
    assert_eq!(
        unwrap_err_code(
            link::handle(
                &ctx,
                1,
                "host.update.start",
                json!({ "run_id": "second", "scope": "all" })
            )
            .await
        ),
        "busy"
    );
    assert_eq!(
        unwrap_err_code(
            link::handle(&ctx, 2, "host.rollback", json!({ "run_id": "rb-busy" })).await
        ),
        "busy"
    );
    assert_eq!(
        unwrap_err_code(
            link::handle(
                &ctx,
                3,
                "host.update.preview",
                json!({ "scope": "incus_ui" })
            )
            .await
        ),
        "busy"
    );
    assert_eq!(
        unwrap_err_code(link::handle(&ctx, 4, "host.reboot", json!({})).await),
        "busy"
    );

    // Flip systemd unit to inactive -> status reconciles stale marker to Failed.
    std::fs::write(&unit_state, "inactive").unwrap();
    let status: StatusReply = serde_json::from_value(unwrap_ok(
        link::handle(&ctx, 5, "host.update.status", json!({})).await,
    ))
    .unwrap();
    let reconciled = status.run.expect("reconciled run returned");
    assert_eq!(reconciled.run_id, "active-1");
    assert_eq!(reconciled.state, RunState::Failed);
    assert!(reconciled.finished_at.is_some());
    assert!(reconciled.error.is_some());
    assert!(!updates_dir.join("active").exists());

    // Seed 11 old runs; starting a new run prunes `<state_dir>/updates/` to the 10 newest runs.
    for i in 1..=11u32 {
        let id = format!("old-{i:02}");
        let old = RunStatus {
            run_id: id.clone(),
            kind: RunKind::Update,
            scope: Some(UpdateScope::IncusUi),
            state: RunState::Succeeded,
            started_at: 2000 + i64::from(i),
            finished_at: Some(2005 + i64::from(i)),
            previous_system: None,
            target_system: None,
            exit_code: Some(0),
            error: None,
            lost_hub: false,
            deleted: Vec::new(),
            freed: None,
            automatic: false,
        };
        std::fs::write(
            updates_dir.join(format!("{id}.json")),
            serde_json::to_string(&old).unwrap(),
        )
        .unwrap();
        std::fs::write(updates_dir.join(format!("{id}.log")), format!("log {id}\n")).unwrap();
    }

    let _ = unwrap_ok(
        link::handle(
            &ctx,
            6,
            "host.update.start",
            json!({ "run_id": "newest-run", "scope": "incus_ui" }),
        )
        .await,
    );
    let _ = wait_for_finish(&ctx, "newest-run").await;

    let mut json_ids: Vec<String> = std::fs::read_dir(&updates_dir)
        .unwrap()
        .filter_map(|e| {
            let name = e.ok()?.file_name().to_string_lossy().into_owned();
            name.strip_suffix(".json").map(str::to_owned)
        })
        .collect();
    json_ids.sort();
    assert_eq!(json_ids.len(), 10, "expected 10 runs, got {json_ids:?}");
    assert!(json_ids.contains(&"newest-run".to_owned()));
    assert!(!json_ids.contains(&"old-01".to_owned()));
    assert!(!json_ids.contains(&"old-02".to_owned()));
    assert!(!updates_dir.join("old-01.log").exists());
    assert!(!updates_dir.join("old-02.log").exists());
    assert!(!updates_dir.join("active-1.json").exists());

    // `systemctl` said that it was over, but the run still writes.
    let runs = || {
        let files = std::fs::read_dir(&bin_dir).unwrap();
        files
            .map(|file| file.unwrap().path())
            .any(|path| path.extension().is_some_and(|e| e == "running"))
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while runs() {
        assert!(Instant::now() < deadline, "the run goes on");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    for d in [root, state_dir, flake, bin_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[tokio::test]
async fn reboot_refuses_not_configured_reboot_disabled_and_busy_and_schedules_when_allowed() {
    let root = fixture_root();
    let state_dir = temp_dir("state-reboot");
    let flake = setup_flake_dir("flake-reboot");
    let bin_dir = temp_dir("bin-reboot");
    let unit_state = bin_dir.join("unit-state");
    let systemd_log = bin_dir.join("systemd-run.log");
    let reboot_log = bin_dir.join("reboot.log");
    std::fs::write(&unit_state, "inactive").unwrap();
    write_fake_systemd_run(&bin_dir, &systemd_log);
    write_fake_systemctl(&bin_dir, &unit_state, &reboot_log);

    // 1. Not configured.
    let ctx_none = apply_ctx(root.clone(), state_dir.clone(), None, &bin_dir);
    assert_eq!(
        unwrap_err_code(link::handle(&ctx_none, 1, "host.reboot", json!({})).await),
        "not_configured"
    );

    // 2. Configured, allow_reboot = false.
    let cfg_no_reboot = UpdateConfig {
        flake: flake.clone(),
        target: "phone-2".into(),
        incus_ui_input: "incus-ui".into(),
        allow_reboot: false,
        reboot_note: Some("reflash boot image".into()),
        link_wait: agent::updates::runner::LINK_WAIT,
        cleanup: Default::default(),
    };
    let ctx_no_reboot = apply_ctx(
        root.clone(),
        state_dir.clone(),
        Some(cfg_no_reboot),
        &bin_dir,
    );
    assert_eq!(
        unwrap_err_code(link::handle(&ctx_no_reboot, 2, "host.reboot", json!({})).await),
        "reboot_disabled"
    );

    // 3. Configured, allow_reboot = true, but update unit is active -> busy.
    let cfg_reboot = UpdateConfig {
        flake: flake.clone(),
        target: "homelab".into(),
        incus_ui_input: "incus-ui".into(),
        allow_reboot: true,
        reboot_note: None,
        link_wait: agent::updates::runner::LINK_WAIT,
        cleanup: Default::default(),
    };
    let updates_dir = state_dir.join("updates");
    std::fs::create_dir_all(&updates_dir).unwrap();
    std::fs::write(updates_dir.join("active"), "busy-run").unwrap();
    std::fs::write(&unit_state, "active").unwrap();

    let ctx_reboot = apply_ctx(root.clone(), state_dir.clone(), Some(cfg_reboot), &bin_dir);
    assert_eq!(
        unwrap_err_code(link::handle(&ctx_reboot, 3, "host.reboot", json!({})).await),
        "busy"
    );
    assert!(!reboot_log.exists());

    // 4. Unit inactive -> reconciles stale marker, replies ok immediately, runs `systemctl reboot` after ~1 s.
    std::fs::write(&unit_state, "inactive").unwrap();
    let started = Instant::now();
    let reply = unwrap_ok(link::handle(&ctx_reboot, 4, "host.reboot", json!({})).await);
    assert_eq!(reply, json!({}));
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "host.reboot should return immediately"
    );
    assert!(
        !reboot_log.exists(),
        "systemctl reboot must wait ~1 s before firing"
    );

    let deadline = Instant::now() + Duration::from_secs(3);
    while !reboot_log.exists() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(reboot_log.exists(), "systemctl reboot was not invoked");
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "systemctl reboot fired too early: {:?}",
        started.elapsed()
    );

    for d in [root, state_dir, flake, bin_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[tokio::test]
async fn host_shutdown_gates_and_delays_systemctl() {
    let root = fixture_root();
    let state_dir = temp_dir("state-shutdown");
    let flake = setup_flake_dir("flake-shutdown");
    let bin_dir = temp_dir("bin-shutdown");
    let unit_state = bin_dir.join("unit-state");
    let log = bin_dir.join("power.log");
    write_fake_systemctl(&bin_dir, &unit_state, &log);

    // 1. Not configured.
    let ctx_none = apply_ctx(root.clone(), state_dir.clone(), None, &bin_dir);
    assert_eq!(
        unwrap_err_code(link::handle(&ctx_none, 1, "host.shutdown", json!({})).await),
        "not_configured"
    );

    // 2. Configured, allow_reboot = false.
    let cfg_no_reboot = UpdateConfig {
        flake: flake.clone(),
        target: "phone-2".into(),
        incus_ui_input: "incus-ui".into(),
        allow_reboot: false,
        reboot_note: Some("reflash boot image".into()),
        link_wait: agent::updates::runner::LINK_WAIT,
        cleanup: Default::default(),
    };
    let ctx_no_reboot = apply_ctx(
        root.clone(),
        state_dir.clone(),
        Some(cfg_no_reboot),
        &bin_dir,
    );
    assert_eq!(
        unwrap_err_code(link::handle(&ctx_no_reboot, 2, "host.shutdown", json!({})).await),
        "reboot_disabled"
    );

    // 3. Configured, allow_reboot = true, replies ok immediately, runs `systemctl poweroff` after ~1 s.
    let cfg_shutdown = UpdateConfig {
        flake: flake.clone(),
        target: "homelab".into(),
        incus_ui_input: "incus-ui".into(),
        allow_reboot: true,
        reboot_note: None,
        link_wait: agent::updates::runner::LINK_WAIT,
        cleanup: Default::default(),
    };
    let ctx_shutdown = apply_ctx(
        root.clone(),
        state_dir.clone(),
        Some(cfg_shutdown),
        &bin_dir,
    );
    let started = Instant::now();
    let reply = unwrap_ok(link::handle(&ctx_shutdown, 3, "host.shutdown", json!({})).await);
    assert_eq!(reply, json!({}));
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "host.shutdown should return immediately"
    );
    assert!(
        !log.exists(),
        "systemctl poweroff must wait ~1 s before firing"
    );

    let deadline = Instant::now() + Duration::from_secs(3);
    while !log.exists() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(log.exists(), "systemctl poweroff was not invoked");
    let contents = std::fs::read_to_string(&log).unwrap();
    assert!(
        contents.contains("poweroff"),
        "expected poweroff arg, got: {contents}"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "systemctl poweroff fired too early: {:?}",
        started.elapsed()
    );

    for d in [root, state_dir, flake, bin_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[tokio::test]
async fn hyphen_prefixed_run_id_and_idents_parse_and_succeed() {
    let root = fixture_root();
    let state_dir = temp_dir("state-hyphen");
    let flake = setup_flake_dir("flake-hyphen");
    let bin_dir = temp_dir("bin-hyphen");
    let store_dir = temp_dir("store-hyphen");
    let switch_log = bin_dir.join("switch.log");
    let systemd_log = bin_dir.join("systemd-run.log");
    let unit_state = bin_dir.join("unit-state");
    let reboot_log = bin_dir.join("reboot.log");
    let new_lock = bin_dir.join("new.lock");
    std::fs::write(&new_lock, new_lock_json()).unwrap();

    let sys1 = make_store_system(&store_dir, "sys-hyphen-1", &switch_log, &root);
    let sys2 = make_store_system(&store_dir, "sys-hyphen-2", &switch_log, &root);
    let profiles = root.join("nix/var/nix/profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    symlink(&sys1, profiles.join("system-1-link")).unwrap();
    symlink(&sys2, profiles.join("system-2-link")).unwrap();
    symlink("system-2-link", profiles.join("system")).unwrap();

    write_fake_systemd_run(&bin_dir, &systemd_log);
    write_fake_systemctl(&bin_dir, &unit_state, &reboot_log);
    write_executable(&bin_dir.join("nix-env"), "#!/bin/sh\nexit 0\n");
    write_fake_nix(
        &bin_dir.join("nix"),
        &format!(
            r#"if [ "$1" = "flake" ] && [ "$2" = "update" ]; then
    out=""
    prev=""
    for arg in "$@"; do
        if [ "$prev" = "--output-lock-file" ]; then out="$arg"; fi
        prev="$arg"
    done
    cp "{new_lock}" "$out"
    exit 0
fi
if [ "$1" = "build" ]; then
    printf '%s\n' "{sys2}"
    exit 0
fi
if [ "$1" = "store" ] && [ "$2" = "diff-closures" ]; then
    exit 0
fi
exit 1
"#,
            new_lock = new_lock.display(),
            sys2 = sys2.display(),
        ),
    );

    let cfg = UpdateConfig {
        flake: flake.clone(),
        target: "-homelab".into(),
        incus_ui_input: "-incus-ui".into(),
        allow_reboot: false,
        reboot_note: None,
        link_wait: agent::updates::runner::LINK_WAIT,
        cleanup: Default::default(),
    };
    let ctx = apply_ctx(root.clone(), state_dir.clone(), Some(cfg), &bin_dir);

    let start_reply = unwrap_ok(
        link::handle(
            &ctx,
            1,
            "host.update.start",
            json!({ "run_id": "-hyphen-run", "scope": "incus_ui" }),
        )
        .await,
    );
    assert_eq!(start_reply["run_id"], "-hyphen-run");
    let update_status = wait_for_finish(&ctx, "-hyphen-run").await;
    let update_run = update_status.run.unwrap();
    assert_eq!(
        update_run.state,
        RunState::Succeeded,
        "run={update_run:?} log={}",
        update_status.log_chunk
    );

    let rb_reply = unwrap_ok(
        link::handle(
            &ctx,
            2,
            "host.rollback",
            json!({ "run_id": "-hyphen-rb", "generation": 1 }),
        )
        .await,
    );
    assert_eq!(rb_reply["run_id"], "-hyphen-rb");
    let rb_status = wait_for_finish(&ctx, "-hyphen-rb").await;
    let rb_run = rb_status.run.unwrap();
    assert_eq!(
        rb_run.state,
        RunState::Succeeded,
        "run={rb_run:?} log={}",
        rb_status.log_chunk
    );

    let sd_args = std::fs::read_to_string(&systemd_log).unwrap();
    assert!(sd_args.contains("--run-id=-hyphen-run"), "{sd_args}");
    assert!(sd_args.contains("--target=-homelab"), "{sd_args}");
    assert!(sd_args.contains("--incus-ui-input=-incus-ui"), "{sd_args}");
    assert!(sd_args.contains("--run-id=-hyphen-rb"), "{sd_args}");

    for d in [root, state_dir, flake, bin_dir, store_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// The fake tools of one host, and what an update of its flake does there.
struct FakeHost {
    root: PathBuf,
    state_dir: PathBuf,
    flake: PathBuf,
    bin: PathBuf,
    store: PathBuf,
}

impl FakeHost {
    fn new(tag: &str) -> Self {
        let host = Self {
            root: fixture_root(),
            state_dir: temp_dir(&format!("state-{tag}")),
            flake: setup_flake_dir(&format!("flake-{tag}")),
            bin: temp_dir(&format!("bin-{tag}")),
            store: temp_dir(&format!("store-{tag}")),
        };
        write_fake_systemd_run(&host.bin, &host.bin.join("systemd-run.log"));
        write_fake_systemctl(&host.bin, &host.unit_state(), &host.bin.join("reboot.log"));
        write_executable(&host.bin.join("nix-env"), "#!/bin/sh\nexit 0\n");
        host
    }

    /// What `systemctl is-active` says, once this file exists.
    fn unit_state(&self) -> PathBuf {
        self.bin.join("unit-state")
    }

    fn updates_dir(&self) -> PathBuf {
        self.state_dir.join("updates")
    }

    /// `nix` that locks `new_lock_json` and builds `system`. `on_call` runs
    /// first, with `$1` the subcommand.
    fn fake_nix(&self, system: &Path, on_call: &str) {
        let new_lock = self.bin.join("new.lock");
        std::fs::write(&new_lock, new_lock_json()).unwrap();
        write_fake_nix(
            &self.bin.join("nix"),
            &format!(
                r#"{on_call}
opt() {{
    want="$1"
    shift
    while [ "$#" -gt 1 ]; do
        if [ "$1" = "$want" ]; then printf '%s' "$2"; return; fi
        shift
    done
}}
case "$1" in
    flake) cat "{new_lock}" > "$(opt --output-lock-file "$@")" ;;
    build)
        link="$(opt --out-link "$@")"
        if [ -n "$link" ]; then ln -s "{system}" "$link"; fi
        echo "{system}"
        ;;
    store) ;;
    *) exit 1 ;;
esac
"#,
                new_lock = new_lock.display(),
                system = system.display(),
            ),
        );
    }

    /// A system whose switch ends with `code`, after going live if `live`.
    fn system(&self, name: &str, live: bool, code: u8) -> PathBuf {
        let system = make_store_system(&self.store, name, &self.bin.join("switch.log"), &self.root);
        let go_live = if live {
            format!(
                "ln -sfn \"{}\" \"{}/run/current-system\"",
                system.display(),
                self.root.display()
            )
        } else {
            String::new()
        };
        write_executable(
            &system.join("bin/switch-to-configuration"),
            &format!("#!/bin/sh\n{go_live}\nexit {code}\n"),
        );
        system
    }

    fn ctx(&self) -> Arc<Ctx> {
        let cfg = UpdateConfig {
            flake: self.flake.clone(),
            target: "homelab".into(),
            incus_ui_input: "incus-ui".into(),
            allow_reboot: false,
            reboot_note: None,
            link_wait: agent::updates::runner::LINK_WAIT,
            cleanup: Default::default(),
        };
        apply_ctx(
            self.root.clone(),
            self.state_dir.clone(),
            Some(cfg),
            &self.bin,
        )
    }

    /// A run the agent knows as running, with or without the `active` marker.
    fn running_run(&self, run_id: &str, active: bool) {
        let dir = self.updates_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let run = json!({
            "run_id": run_id, "kind": "update", "scope": "all",
            "state": "running", "started_at": 1000,
        });
        std::fs::write(dir.join(format!("{run_id}.json")), run.to_string()).unwrap();
        if active {
            std::fs::write(dir.join("active"), run_id).unwrap();
        }
    }
}

impl Drop for FakeHost {
    fn drop(&mut self) {
        for dir in [
            &self.root,
            &self.state_dir,
            &self.flake,
            &self.bin,
            &self.store,
        ] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

async fn start_all(ctx: &Arc<Ctx>, run_id: &str) -> AgentMsg {
    let args = json!({ "run_id": run_id, "scope": "all" });
    link::handle(ctx, 1, "host.update.start", args).await
}

async fn status_of(ctx: &Arc<Ctx>, run_id: &str) -> RunStatus {
    let args = json!({ "run_id": run_id });
    let reply = unwrap_ok(link::handle(ctx, 2, "host.update.status", args).await);
    let reply: StatusReply = serde_json::from_value(reply).unwrap();
    reply.run.expect("the run is known")
}

/// A group of this user besides the usual one, if there is any.
fn other_group() -> Option<u32> {
    let out = Command::new("id").arg("-G").output().unwrap();
    let groups = String::from_utf8(out.stdout).unwrap();
    let mut groups = groups.split_whitespace().map(|g| g.parse().unwrap());
    let own: u32 = groups.next().unwrap();
    // One that isn't mapped here, as in a user namespace, can't be given.
    groups.find(|g| *g != own && *g != 65534)
}

/// Run as root (`unshare --map-root-user --map-auto`), the flake is another
/// user's here; run as a normal user, its lock is of another group at most.
#[tokio::test]
async fn a_flake_of_another_user_is_read_as_theirs_and_its_lock_stays_theirs() {
    let host = FakeHost::new("owner");
    let lock = host.flake.join("flake.lock");
    let root = std::fs::metadata(&host.flake).unwrap().uid() == 0;
    if root {
        for path in [&host.flake, &lock] {
            std::os::unix::fs::chown(path, Some(1), Some(1)).unwrap();
        }
    } else if let Some(group) = other_group() {
        std::os::unix::fs::chown(&lock, None, Some(group)).unwrap();
    }
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o640)).unwrap();
    let before = std::fs::metadata(&lock).unwrap();

    let calls = host.bin.join("calls");
    let system = host.system("sys", true, 0);
    host.fake_nix(
        &system,
        &format!(r#"echo "$1 ${{SUDO_UID-none}}" >> "{}""#, calls.display()),
    );
    let ctx = host.ctx();
    unwrap_ok(link::handle(&ctx, 1, "host.update.check", json!({})).await);
    let preview = json!({ "scope": "all" });
    unwrap_ok(link::handle(&ctx, 1, "host.update.preview", preview).await);
    unwrap_ok(start_all(&ctx, "run-owner").await);
    let status = wait_for_finish(&ctx, "run-owner").await;
    assert_eq!(status.run.unwrap().state, RunState::Succeeded);

    let owner = if root { "1" } else { "none" };
    assert_eq!(
        std::fs::read_to_string(&calls).unwrap(),
        format!(
            "flake {owner}\nflake {owner}\nbuild {owner}\nflake {owner}\nbuild {owner}\nstore none\n"
        )
    );
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), new_lock_json());
    let after = std::fs::metadata(&lock).unwrap();
    assert_eq!(
        (after.uid(), after.gid(), after.mode()),
        (before.uid(), before.gid(), before.mode())
    );
    assert_ne!(after.ino(), before.ino(), "replaced, not written in place");
}

/// Everything the updater writes fails here, as on a full disk; what it
/// deletes is still deleted.
#[tokio::test]
async fn a_run_whose_end_could_not_be_written_is_failed_not_running_for_ever() {
    let host = FakeHost::new("full");
    host.fake_nix(&host.system("sys", true, 0), "");
    let launcher = host.bin.join("systemd-run");
    let script = std::fs::read_to_string(&launcher).unwrap();
    let full = script.replace(
        "        env -i",
        "        trap '' XFSZ; ulimit -f 0; env -i",
    );
    assert_ne!(full, script);
    write_executable(&launcher, &full);

    let ctx = host.ctx();
    unwrap_ok(start_all(&ctx, "run-full").await);
    let status = wait_for_finish(&ctx, "run-full").await;
    let run = status.run.unwrap();
    assert_eq!(run.state, RunState::Failed);
    assert!(run.finished_at.is_some());
    assert!(!host.updates_dir().join("active").exists());
}

#[tokio::test]
async fn a_run_that_nothing_runs_is_failed_even_if_that_cannot_be_written() {
    let host = FakeHost::new("orphan");
    host.running_run("orphan", false);
    let ctx = host.ctx();

    // Its unit still runs: not over.
    std::fs::write(host.unit_state(), "active").unwrap();
    assert_eq!(status_of(&ctx, "orphan").await.state, RunState::Running);

    std::fs::write(host.unit_state(), "inactive").unwrap();
    let dir = host.updates_dir();
    let mode = |mode| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode));
    mode(0o500).unwrap();
    let run = status_of(&ctx, "orphan").await;
    mode(0o700).unwrap();
    assert_eq!(run.state, RunState::Failed);
    assert!(run.finished_at.is_some());
    assert!(run.error.unwrap().contains("incus-ui-update-orphan"));

    // And stored as soon as that works.
    assert_eq!(status_of(&ctx, "orphan").await.state, RunState::Failed);
    let stored = std::fs::read_to_string(dir.join("orphan.json")).unwrap();
    assert!(stored.contains("\"failed\""), "{stored}");
}

#[tokio::test]
async fn a_run_stays_active_while_systemd_cannot_be_asked() {
    let host = FakeHost::new("mute");
    host.running_run("live", true);
    write_executable(
        &host.bin.join("systemctl"),
        "#!/bin/sh\necho 'Failed to connect to system scope bus' >&2\nexit 1\n",
    );
    let ctx = host.ctx();
    assert_eq!(status_of(&ctx, "live").await.state, RunState::Running);
    assert!(host.updates_dir().join("active").exists());
    assert_eq!(unwrap_err_code(start_all(&ctx, "second").await), "busy");
}

/// The unit may be queued all the same.
#[tokio::test]
async fn a_start_whose_systemd_run_timed_out_is_settled_by_its_status() {
    let host = FakeHost::new("slow");
    write_executable(&host.bin.join("systemd-run"), "#!/bin/sh\nexec sleep 60\n");
    std::fs::write(host.unit_state(), "active").unwrap();
    let ctx = host.ctx();

    // With nothing else to do, the paused clock jumps to the timeout.
    tokio::time::pause();
    let reply = start_all(&ctx, "run-slow").await;
    tokio::time::resume();
    assert_eq!(unwrap_ok(reply)["run_id"], "run-slow");
    assert_eq!(status_of(&ctx, "run-slow").await.state, RunState::Running);

    std::fs::write(host.unit_state(), "inactive").unwrap();
    assert_eq!(status_of(&ctx, "run-slow").await.state, RunState::Failed);
}

#[tokio::test]
async fn the_lock_on_disk_is_the_reference_of_an_update() {
    let mut host = FakeHost::new("reference");
    // Nix follows a link in `--flake`, but refuses one in this option.
    let real = host.flake.canonicalize().unwrap();
    host.flake = host.bin.join("linked-flake");
    std::os::unix::fs::symlink(&real, &host.flake).unwrap();
    let calls = host.bin.join("calls");
    host.fake_nix(
        &host.system("sys", true, 0),
        &format!(r#"echo "$*" >> "{}""#, calls.display()),
    );
    let ctx = host.ctx();
    let preview = json!({ "scope": "incus_ui" });
    unwrap_ok(link::handle(&ctx, 1, "host.update.check", json!({})).await);
    unwrap_ok(link::handle(&ctx, 1, "host.update.preview", preview).await);
    unwrap_ok(start_all(&ctx, "run-reference").await);
    wait_for_finish(&ctx, "run-reference").await;

    let calls = std::fs::read_to_string(&calls).unwrap();
    let locks: Vec<&str> = calls.lines().filter(|l| l.starts_with("flake ")).collect();
    let reference = format!("--reference-lock-file {}/flake.lock", real.display());
    assert_eq!(locks.len(), 3, "{calls}");
    assert!(locks.iter().all(|l| l.contains(&reference)), "{calls}");
}

/// Locked anew, a pinned tarball loses its `rev`: nothing about it has changed,
/// so neither the system is built from that nor the lock on disk gets it.
#[tokio::test]
async fn an_input_with_the_same_content_keeps_its_lock_entry() {
    let host = FakeHost::new("pinned");
    let built = host.bin.join("built.lock");
    host.fake_nix(
        &host.system("sys", true, 0),
        &format!(
            r#"if [ "$1" = build ]; then
    last=
    for arg in "$@"; do
        if [ "$last" = --reference-lock-file ]; then cat "$arg" > "{}"; fi
        last="$arg"
    done
fi"#,
            built.display()
        ),
    );
    let pinned = r#""narHash": "sha256-same",
        "rev": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb""#;
    let rev = r#""rev": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb""#;
    let lock = host.flake.join("flake.lock");
    std::fs::write(&lock, old_lock_json().replace(rev, pinned)).unwrap();
    let relocked = new_lock_json().replace(rev, r#""narHash": "sha256-same""#);
    std::fs::write(host.bin.join("new.lock"), relocked).unwrap();

    let ctx = host.ctx();
    unwrap_ok(start_all(&ctx, "run-pinned").await);
    let status = wait_for_finish(&ctx, "run-pinned").await;
    let run = status.run.unwrap();
    assert_eq!(run.state, RunState::Succeeded, "{}", status.log_chunk);

    let want: Value = serde_json::from_str(&new_lock_json().replace(rev, pinned)).unwrap();
    for file in [&built, &lock] {
        let got = std::fs::read_to_string(file).unwrap();
        let got: Value = serde_json::from_str(&got).unwrap();
        assert_eq!(got, want, "{}", file.display());
    }
}

/// A garbage collection may come between the build and `nix-env --set`.
#[tokio::test]
async fn the_built_system_is_linked_until_the_profile_has_it() {
    let host = FakeHost::new("gc");
    let system = host.system("sys", true, 0);
    let link = host.bin.join("link");
    host.fake_nix(
        &system,
        &format!(
            r#"[ "$1" != build ] || echo "$*" | sed -n 's/.*--out-link \([^ ]*\) .*/\1/p' > "{}""#,
            link.display()
        ),
    );
    write_executable(
        &host.bin.join("nix-env"),
        &format!("#!/bin/sh\nreadlink \"$(cat {})\"\n", link.display()),
    );
    let ctx = host.ctx();
    unwrap_ok(start_all(&ctx, "run-gc").await);
    let status = wait_for_finish(&ctx, "run-gc").await;
    let run = status.run.unwrap();
    assert_eq!(run.state, RunState::Succeeded, "{}", status.log_chunk);
    let set = format!("==> Setting system profile\n{}\n", system.display());
    assert!(status.log_chunk.contains(&set), "{}", status.log_chunk);
    let link = PathBuf::from(std::fs::read_to_string(&link).unwrap().trim());
    assert!(link.symlink_metadata().is_err(), "{link:?} is still there");
}

#[tokio::test]
async fn a_switch_that_failed_after_going_live_says_so() {
    let units = "the new system is active, but some units failed to start or restart";
    let activation = "the new system is active, but part of its activation failed";
    for (live, code, expected) in [
        (true, 4, units),
        (true, 2, activation),
        (true, 1, "switch-to-configuration exited with"),
        (false, 4, "switch-to-configuration exited with"),
    ] {
        let host = FakeHost::new("late");
        let system = host.system("sys", live, code);
        host.fake_nix(&system, "");
        let profiles = host.root.join("nix/var/nix/profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        symlink(&system, profiles.join("system-1-link")).unwrap();
        let ctx = host.ctx();

        for rollback in [false, true] {
            let _ = std::fs::remove_file(host.root.join("run/current-system"));
            let id = if rollback { "rollback" } else { "update" };
            if rollback {
                let args = json!({ "run_id": id, "generation": 1 });
                unwrap_ok(link::handle(&ctx, 1, "host.rollback", args).await);
            } else {
                unwrap_ok(start_all(&ctx, id).await);
            }
            let run = wait_for_finish(&ctx, id).await.run.unwrap();
            assert_eq!(run.state, RunState::Failed);
            assert_eq!(run.exit_code, Some(code.into()));
            assert_eq!(run.target_system.as_deref(), system.to_str());
            let error = run.error.unwrap();
            assert!(error.starts_with(expected), "{id}, exit {code}: {error}");
        }
    }
}

/// The hub needs it when the agent is gone or replaced by the switch.
#[tokio::test]
async fn the_target_is_known_while_it_switches() {
    let host = FakeHost::new("target");
    let system = host.system("sys", true, 0);
    let release = host.bin.join("release");
    write_executable(
        &system.join("bin/switch-to-configuration"),
        &format!(
            "#!/bin/sh\nwhile [ ! -e \"{}\" ]; do sleep 0.02; done\n",
            release.display()
        ),
    );
    host.fake_nix(&system, "");
    let ctx = host.ctx();
    unwrap_ok(start_all(&ctx, "run-target").await);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let run = status_of(&ctx, "run-target").await;
        assert_eq!(run.state, RunState::Running);
        if run.target_system.as_deref() == system.to_str() {
            break;
        }
        assert!(Instant::now() < deadline, "no target: {run:?}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    std::fs::write(&release, "").unwrap();
    let run = wait_for_finish(&ctx, "run-target").await.run.unwrap();
    assert_eq!(run.state, RunState::Succeeded);
}

/// The hub must hear it at once, and the next start must not find a run in its way.
#[tokio::test]
async fn a_start_that_systemd_refuses_fails_and_leaves_nothing_active() {
    let host = FakeHost::new("refused");
    write_executable(
        &host.bin.join("systemd-run"),
        "#!/bin/sh\necho 'Failed to start transient service unit' >&2\nexit 1\n",
    );
    let ctx = host.ctx();
    let AgentMsg::Res { ok, error, .. } = start_all(&ctx, "run-refused").await else {
        panic!("not a reply");
    };
    assert!(!ok);
    let message = error.expect("an error").message;
    assert!(message.contains("transient service unit"), "{message}");

    let args = json!({"run_id": "run-refused"});
    let reply = unwrap_ok(link::handle(&ctx, 2, "host.update.status", args).await);
    assert_eq!(reply["run"]["state"], "failed", "{reply}");
    let log = reply["log_chunk"].as_str().unwrap();
    assert!(
        log.contains("==> Failed: systemd-run exited with"),
        "{log:?}"
    );

    write_fake_systemd_run(&host.bin, &host.bin.join("systemd-run.log"));
    host.fake_nix(&host.store.join("none"), "exit 1");
    unwrap_ok(start_all(&ctx, "run-next").await);
    wait_for_finish(&ctx, "run-next").await;
}

impl FakeHost {
    /// Say where the agent of `system` writes that the hub answers.
    fn has_link_file(&self, system: &Path) -> PathBuf {
        let file = self.bin.join("linked");
        let units = system.join("etc/systemd/system");
        std::fs::create_dir_all(&units).unwrap();
        let unit = format!(
            "[Service]\nExecStart=\"/a\" \"--link-file={}\"\n",
            file.display()
        );
        std::fs::write(units.join("incus-ui-agent.service"), unit).unwrap();
        file
    }

    /// What the detached updater does, from a live system `old` to `new`.
    async fn applies(&self, old: &Path, new: &Path, kind: RunKind, wait: Duration) -> RunStatus {
        let live = self.root.join("run/current-system");
        let _ = std::fs::remove_file(&live);
        symlink(old, &live).unwrap();
        self.fake_nix(new, "");
        let profiles = self.root.join("nix/var/nix/profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        let _ = symlink(new, profiles.join("system-1-link"));
        let ctx = self.ctx();
        let args = ApplyArgs {
            state_dir: self.state_dir.clone(),
            run_id: "r1".into(),
            kind,
            scope: (kind == RunKind::Update).then_some(UpdateScope::All),
            flake: Some(self.flake.clone()),
            target: Some("homelab".into()),
            incus_ui_input: "incus-ui".into(),
            generation: Some(1),
            generations: Vec::new(),
            root: self.root.clone(),
            link_wait: wait,
        };
        let tools = ToolBins {
            nix: self.bin.join("nix"),
            nix_env: self.bin.join("nix-env"),
            systemd_run: self.bin.join("systemd-run"),
            systemctl: self.bin.join("systemctl"),
        };
        let _ = runner::apply(args, &tools).await;
        status_of(&ctx, "r1").await
    }

    fn live(&self) -> PathBuf {
        std::fs::read_link(self.root.join("run/current-system")).unwrap()
    }

    fn lock(&self) -> String {
        std::fs::read_to_string(self.flake.join("flake.lock")).unwrap()
    }
}

/// Nobody can reach such a host from the app.
#[tokio::test]
async fn a_system_that_loses_the_hub_is_taken_back() {
    for (kind, code) in [
        (RunKind::Update, 0),
        // As when it is the agent that didn't start.
        (RunKind::Update, 4),
        (RunKind::Rollback, 0),
    ] {
        let host = FakeHost::new("lost");
        let calls = host.bin.join("nix-env.log");
        write_executable(
            &host.bin.join("nix-env"),
            &format!("#!/bin/sh\necho \"$*\" >> \"{}\"\n", calls.display()),
        );
        let old = host.system("old", true, 0);
        let new = host.system("new", true, code);
        // That of the agent before.
        let file = host.has_link_file(&new);
        std::fs::write(&file, "").unwrap();
        let run = host.applies(&old, &new, kind, Duration::ZERO).await;
        assert_eq!(run.state, RunState::Failed, "{run:?}");
        let why = "the agent of the new system didn't reach the hub in 0 min, \
                   so the system before is back";
        assert_eq!(run.error.as_deref(), Some(why));
        assert!(run.lost_hub);
        assert_eq!(host.live(), old);
        assert_eq!(host.lock(), old_lock_json());
        let calls = std::fs::read_to_string(&calls).unwrap();
        let last = calls.lines().last().unwrap();
        assert!(
            last.ends_with(&format!("--set {}", old.display())),
            "{last}"
        );
    }
}

#[tokio::test]
async fn a_system_that_reaches_the_hub_stays() {
    let host = FakeHost::new("linked");
    let old = host.system("old", true, 0);
    let new = host.system("new", true, 0);
    let file = host.has_link_file(&new);
    let agent = tokio::spawn(async move {
        loop {
            std::fs::write(&file, "").unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let wait = Duration::from_secs(20);
    let run = host.applies(&old, &new, RunKind::Update, wait).await;
    agent.abort();
    assert_eq!(run.state, RunState::Succeeded, "{run:?}");
    assert_eq!(host.live(), new);
    assert_ne!(host.lock(), old_lock_json());
}

/// A system before this one, or a host without the hub's agent: nothing to go by.
#[tokio::test]
async fn a_system_without_a_link_file_isnt_waited_for() {
    let host = FakeHost::new("unknown");
    let old = host.system("old", true, 0);
    let new = host.system("new", true, 0);
    let run = host
        .applies(&old, &new, RunKind::Update, Duration::ZERO)
        .await;
    assert_eq!(run.state, RunState::Succeeded, "{run:?}");
    assert_eq!(host.live(), new);
}

#[tokio::test]
async fn a_way_back_that_fails_says_so() {
    let host = FakeHost::new("stuck");
    let old = host.system("old", true, 1);
    let new = host.system("new", true, 0);
    host.has_link_file(&new);
    let run = host
        .applies(&old, &new, RunKind::Update, Duration::ZERO)
        .await;
    let error = run.error.unwrap();
    let why = "going back to the system before: its switch exited with exit status: 1";
    assert!(error.ends_with(why), "{error}");
}

/// A host with the generations 1 to 8 whose tools write what they are asked.
struct CleanHost {
    host: FakeHost,
    done: PathBuf,
}

impl CleanHost {
    fn new(tag: &str, boot_code: u8) -> Self {
        let host = FakeHost::new(tag);
        let done = host.bin.join("done.log");
        let profiles = host.root.join("nix/var/nix/profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        for n in 1..=8 {
            let system = host.store.join(n.to_string());
            std::fs::create_dir_all(system.join("bin")).unwrap();
            write_executable(
                &system.join("bin/switch-to-configuration"),
                &format!(
                    "#!/bin/sh\necho \"{n} $*\" >> \"{}\"\nexit {boot_code}\n",
                    done.display()
                ),
            );
            symlink(&system, profiles.join(format!("system-{n}-link"))).unwrap();
        }
        symlink("system-8-link", profiles.join("system")).unwrap();
        for (link, n) in [("current-system", "8"), ("booted-system", "2")] {
            let link = host.root.join("run").join(link);
            let _ = std::fs::remove_file(&link);
            symlink(host.store.join(n), link).unwrap();
        }
        write_executable(
            &host.bin.join("nix-env"),
            &format!(
                r#"#!/bin/sh
echo "nix-env $*" >> "{done}"
shift 3
for n in "$@"; do rm "{profiles}/system-$n-link"; done
"#,
                done = done.display(),
                profiles = profiles.display(),
            ),
        );
        write_fake_nix(
            &host.bin.join("nix"),
            &format!(
                "echo \"nix $*\" >> \"{}\"\necho '12 store paths deleted, 4.2 GiB freed'\n",
                done.display()
            ),
        );
        Self { host, done }
    }

    fn done(&self) -> Vec<String> {
        let text = std::fs::read_to_string(&self.done).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    fn deletes(&self, numbers: &str) -> String {
        let profile = self.host.root.join("nix/var/nix/profiles/system");
        format!(
            "nix-env -p {} --delete-generations {numbers}",
            profile.display()
        )
    }

    async fn info(&self, ctx: &Arc<Ctx>) -> Value {
        unwrap_ok(link::handle(ctx, 1, "host.cleanup.info", json!({})).await)
    }
}

#[tokio::test]
async fn a_cleanup_deletes_what_was_asked_and_is_old_then_the_rest_of_the_store() {
    let host = CleanHost::new("clean", 0);
    let ctx = host.host.ctx();
    let info = host.info(&ctx).await;
    assert_eq!(info["keep"], 5);
    assert_eq!(info["automatic"], false);
    assert_eq!(info["last"], Value::Null);
    // 2 was booted.
    assert_eq!(info["removable"], json!([3, 1]));

    // Neither one that stays nor one that isn't there.
    let args = json!({ "run_id": "c1", "generations": [99, 8, 4, 2, 1] });
    unwrap_ok(link::handle(&ctx, 2, "host.cleanup", args).await);
    let status = wait_for_finish(&ctx, "c1").await;
    let run = status.run.unwrap();
    assert_eq!(
        (run.kind, run.state),
        (RunKind::Cleanup, RunState::Succeeded)
    );
    assert_eq!(run.target_system, None);
    let done = host.done();
    assert_eq!(done.len(), 3, "{done:?}");
    assert_eq!(done[0], host.deletes("1"));
    // Before the files go, for the system that is the default one.
    assert_eq!(done[1], "8 boot");
    assert!(done[2].starts_with("nix ") && done[2].ends_with("store gc --quiet"));

    let info = host.info(&ctx).await;
    assert_eq!(info["removable"], json!([3]));
    assert_eq!(info["last"]["state"], "succeeded");
    assert_eq!(info["last"]["deleted"], json!([1]));
    assert_eq!(info["last"]["freed"], "4.2 GiB");
    assert!(info["log"].as_str().unwrap().contains("4.2 GiB freed"));
}

/// An entry of the boot menu could lead to what is gone.
#[tokio::test]
async fn a_boot_menu_that_cannot_be_updated_keeps_the_store() {
    let host = CleanHost::new("clean-boot", 1);
    let ctx = host.host.ctx();
    for (id, generations) in [("c1", json!([3, 1])), ("c2", json!([]))] {
        let args = json!({ "run_id": id, "generations": generations });
        unwrap_ok(link::handle(&ctx, 2, "host.cleanup", args).await);
        let run = wait_for_finish(&ctx, id).await.run.unwrap();
        assert_eq!(run.state, RunState::Failed);
        assert!(run.error.unwrap().contains("left as it is"));
    }
    assert_eq!(
        host.done(),
        [host.deletes("3 1"), "8 boot".into(), "8 boot".into()]
    );
}

#[tokio::test]
async fn a_cleanup_is_refused_without_updates_and_while_a_run_is_active() {
    let host = CleanHost::new("clean-busy", 0);
    let ctx = host.host.ctx();
    let fake = &host.host;
    let without = apply_ctx(fake.root.clone(), fake.state_dir.clone(), None, &fake.bin);
    let args = json!({ "run_id": "c1", "generations": [1] });
    for (op, args) in [
        ("host.cleanup", args.clone()),
        ("host.cleanup.info", json!({})),
    ] {
        let code = unwrap_err_code(link::handle(&without, 1, op, args).await);
        assert_eq!(code, "not_configured", "{op}");
    }
    for bad in [
        json!({ "run_id": "c1" }),
        json!({ "run_id": "../x", "generations": [1] }),
    ] {
        let code = unwrap_err_code(link::handle(&ctx, 1, "host.cleanup", bad).await);
        assert_eq!(code, "bad_args");
    }

    fake.running_run("r1", true);
    std::fs::write(fake.unit_state(), "active\n").unwrap();
    let code = unwrap_err_code(link::handle(&ctx, 1, "host.cleanup", args).await);
    assert_eq!(code, "busy");
    assert_eq!(host.done(), Vec::<String>::new());
}

/// The runs of updates tell which system lost the hub.
#[tokio::test]
async fn cleanups_take_no_place_from_the_runs_of_updates() {
    let host = CleanHost::new("clean-prune", 0);
    let ctx = host.host.ctx();
    for n in 0..runner::MAX_KEPT_RUNS {
        host.host.running_run(&format!("r{n}"), false);
    }
    for id in ["c1", "c2"] {
        let args = json!({ "run_id": id, "generations": [] });
        unwrap_ok(link::handle(&ctx, 2, "host.cleanup", args).await);
        wait_for_finish(&ctx, id).await;
    }
    let dir = host.host.updates_dir();
    assert!(!dir.join("c1.json").exists() && !dir.join("c1.log").exists());
    assert!(dir.join("c2.json").exists());
    for n in 0..runner::MAX_KEPT_RUNS {
        assert!(dir.join(format!("r{n}.json")).exists(), "r{n}");
    }
}

#[tokio::test]
async fn a_host_cleans_itself_once_a_week() {
    let host = CleanHost::new("clean-weekly", 0);
    let ctx = host.host.ctx();
    let cfg = ctx.update.as_ref().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let week = agent::updates::cleanup::INTERVAL_SECS;
    let clean_at = |at| ctx.updates.clean_if_due(&ctx.state_dir, &ctx.root, cfg, at);

    // The first week starts now.
    clean_at(now - week).await;
    assert!(!host.host.updates_dir().join("active").exists());
    clean_at(now).await;
    let id = format!("cleanup-{now}");
    let run = wait_for_finish(&ctx, &id).await.run.unwrap();
    assert!(run.automatic);
    assert_eq!(run.deleted, [3, 1]);
    clean_at(now + 60).await;
    assert_eq!(host.done().len(), 3);
}
