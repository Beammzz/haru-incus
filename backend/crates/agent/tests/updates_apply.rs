//! Integration tests for detached `apply-update`, `host.update.start`,
//! `host.update.status`, `host.rollback`, `host.reboot`, and active-run gating.

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent::host_shell::HostShell;
use agent::incus::Incus;
use agent::link::{self, Ctx, UpdateConfig};
use agent::updates::{RunKind, RunState, RunStatus, StatusReply, ToolBins, UpdateScope, Updates};
use protocol::AgentMsg;
use serde_json::{Value, json};

mod common;
use common::{fixture_root, temp_dir};

fn write_executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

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
        state_dir,
        update,
        is_hub_host: false,
        updates: Updates::with_tools(tools).with_self_exe(agent_exe()),
    })
}

/// Like the real one, it gives the unit none of its own environment, only the
/// `PATH` set with `--setenv` (here behind the fake tools).
fn write_fake_systemd_run(bin_dir: &Path, args_log: &Path) {
    let script = bin_dir.join("systemd-run");
    write_executable(
        &script,
        &format!(
            r#"#!/bin/sh
set -eu
printf '%s\n---\n' "$*" >> "{args_log}"
unit=""
unit_path="{bin_dir}"
while [ "$#" -gt 0 ]; do
    case "$1" in
        --unit=*) unit="${{1#--unit=}}" ;;
        --setenv=PATH=*) unit_path="$unit_path:${{1#--setenv=PATH=}}" ;;
        --)
            shift
            break
            ;;
    esac
    shift
done
if [ -n "$unit" ]; then
    runfile="{bin_dir}/${{unit}}.running"
    : > "$runfile"
    (
        trap 'rm -f "$runfile"' EXIT
        env -i PATH="$unit_path" "$@"
    ) </dev/null >/dev/null 2>&1 &
else
    nohup env -i PATH="$unit_path" "$@" </dev/null >/dev/null 2>&1 &
fi
exit 0
"#,
            args_log = args_log.display(),
            bin_dir = bin_dir.display(),
        ),
    );
}

fn write_fake_systemctl(bin_dir: &Path, state_file: &Path, reboot_log: &Path) {
    let script = bin_dir.join("systemctl");
    write_executable(
        &script,
        &format!(
            r#"#!/bin/sh
set -eu
if [ "$1" = "is-active" ]; then
    shift
    if [ "${{1:-}}" = "--" ]; then
        shift
    fi
    unit="${{1:-}}"
    if [ -f "{state_file}" ]; then
        state="$(cat "{state_file}")"
    elif [ -n "$unit" ] && [ -f "{bin_dir}/${{unit}}.running" ]; then
        state="active"
    else
        state="inactive"
    fi
    printf '%s\n' "$state"
    case "$state" in
        active|activating) exit 0 ;;
        *) exit 3 ;;
    esac
fi
if [ "$1" = "reboot" ]; then
    date +%s%3N >> "{reboot_log}"
    exit 0
fi
echo "unexpected systemctl args: $*" >&2
exit 1
"#,
            state_file = state_file.display(),
            bin_dir = bin_dir.display(),
            reboot_log = reboot_log.display(),
        ),
    );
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
    write_executable(
        &bin_dir.join("nix"),
        &format!(
            r#"#!/bin/sh
set -eu
if [ "$1" = "flake" ] && [ "$2" = "update" ]; then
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
    write_executable(
        &bin_dir.join("nix"),
        &format!(
            r#"#!/bin/sh
set -eu
printf '%s\n---\n' "$*" >> "{nix_log}"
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
    assert!(nix_calls.contains("--no-link"), "{nix_calls}");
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
    write_executable(
        &bin_dir.join("nix"),
        &format!(
            r#"#!/bin/sh
set -eu
if [ "$1" = "flake" ] && [ "$2" = "update" ]; then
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
    write_executable(
        &bin_dir.join("nix"),
        &format!(
            r#"#!/bin/sh
set -eu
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
