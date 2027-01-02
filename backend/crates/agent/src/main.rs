use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use agent::host_shell::HostShell;
use agent::link::{self, Ctx, UpdateConfig};
use agent::pulse::Pulse;
use agent::updates::runner::{self, ApplyArgs, is_valid_nix_ident};
use agent::updates::{CleanupConfig, RunKind, ToolBins, UpdateScope, cleanup};
use agent::{enroll, incus, state};
use clap::{Parser, Subcommand};
use tracing::level_filters::LevelFilter;
use tracing_subscriber::layer::{Filter, Layer as _, SubscriberExt as _};
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{EnvFilter, filter, registry::LookupSpan};

#[derive(Parser)]
#[command(name = "incus-ui-agent", version, about = "HaruIncus per-host agent")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Enroll this host with the hub using a one-time token from the UI.
    Enroll {
        /// The token, or `-` to read it from stdin (keeps it out of the process list).
        token: String,
        #[arg(long, default_value = state::DEFAULT_DIR)]
        state_dir: PathBuf,
        /// Replace an existing enrollment.
        #[arg(long)]
        force: bool,
    },
    /// Keep the link to the hub up.
    Run {
        #[arg(long, default_value = state::DEFAULT_DIR)]
        state_dir: PathBuf,
        #[arg(long, default_value = incus::DEFAULT_SOCKET)]
        incus_socket: PathBuf,
        /// User whose login shell the host shell runs.
        #[arg(long, default_value = "root")]
        shell_user: String,
        /// The `login` that starts it.
        #[arg(long, default_value = "login")]
        login_program: PathBuf,
        /// OpenSSH's `sftp-server`, for the host's files in the app (off without it).
        #[arg(long)]
        sftp_server: Option<PathBuf>,
        /// Local NixOS flake directory to update (enables OS update actions when set).
        #[arg(long)]
        update_flake: Option<PathBuf>,
        /// `nixosConfigurations.<target>` attribute to build (required with `--update-flake`).
        #[arg(long)]
        update_target: Option<String>,
        /// Flake input name for the `incus-ui` update scope.
        #[arg(long, default_value = "incus-ui")]
        update_incus_ui_input: String,
        /// Allow `host.reboot` when updates are enabled.
        #[arg(long)]
        allow_reboot: bool,
        /// Optional instructions shown when rebooting is manual.
        #[arg(long)]
        reboot_note: Option<String>,
        /// Mark this host as the one running the hub.
        #[arg(long)]
        is_hub_host: bool,
        /// Disable automatically opening firewall ports for running instances' proxy devices.
        #[arg(long)]
        disable_auto_firewall: bool,
        /// A file to write while the hub answers. An update that leaves the
        /// host without it is taken back.
        #[arg(long)]
        link_file: Option<PathBuf>,
        /// How long it has for that, in minutes. The hub gives up on a host
        /// after 30.
        #[arg(long, default_value_t = runner::LINK_WAIT.as_secs() / 60, value_parser = clap::value_parser!(u64).range(1..=25))]
        undo_after: u64,
        /// How many of the newest NixOS generations a cleanup keeps.
        #[arg(long, default_value_t = cleanup::KEEP, value_parser = clap::value_parser!(u32).range(1..))]
        cleanup_keep: u32,
        /// Delete old generations, and what nothing uses, once a week.
        #[arg(long)]
        cleanup_weekly: bool,
    },
    /// Internal detached runner invoked via `systemd-run`.
    #[command(hide = true)]
    ApplyUpdate {
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long)]
        run_id: String,
        #[arg(long, value_parser = parse_run_kind)]
        kind: RunKind,
        #[arg(long, value_parser = parse_update_scope)]
        scope: Option<UpdateScope>,
        #[arg(long)]
        flake: Option<PathBuf>,
        #[arg(long)]
        target: Option<String>,
        #[arg(long, default_value = "incus-ui")]
        incus_ui_input: String,
        #[arg(long)]
        generation: Option<u32>,
        /// A generation that a cleanup deletes.
        #[arg(long)]
        delete_generation: Vec<u32>,
        #[arg(long, default_value = "/")]
        root: PathBuf,
        /// How long the new system has to reach the hub, in seconds.
        #[arg(long, default_value_t = runner::LINK_WAIT.as_secs())]
        link_wait: u64,
    },
}

fn parse_run_kind(s: &str) -> Result<RunKind, String> {
    match s {
        "update" => Ok(RunKind::Update),
        "rollback" => Ok(RunKind::Rollback),
        "cleanup" => Ok(RunKind::Cleanup),
        other => Err(format!(
            "invalid kind {other:?}: expected update, rollback or cleanup"
        )),
    }
}

fn parse_update_scope(s: &str) -> Result<UpdateScope, String> {
    match s {
        "incus_ui" => Ok(UpdateScope::IncusUi),
        "all" => Ok(UpdateScope::All),
        other => Err(format!("invalid scope {other:?}: expected incus_ui or all")),
    }
}

fn validate_update_flags(
    flake: Option<PathBuf>,
    target: Option<String>,
    incus_ui_input: String,
    allow_reboot: bool,
    reboot_note: Option<String>,
) -> anyhow::Result<Option<UpdateConfig>> {
    let Some(flake) = flake else {
        if allow_reboot {
            tracing::warn!("--allow-reboot ignored because --update-flake is not set");
        }
        return Ok(None);
    };
    let target = target
        .ok_or_else(|| anyhow::anyhow!("--update-target is required when --update-flake is set"))?;
    if !is_valid_nix_ident(&target) {
        anyhow::bail!("invalid --update-target {target:?}: must match ^[A-Za-z0-9._-]{{1,128}}$");
    }
    if !is_valid_nix_ident(&incus_ui_input) {
        anyhow::bail!(
            "invalid --update-incus-ui-input {incus_ui_input:?}: must match ^[A-Za-z0-9._-]{{1,128}}$"
        );
    }
    Ok(Some(UpdateConfig {
        flake,
        target,
        incus_ui_input,
        allow_reboot,
        reboot_note: reboot_note.filter(|s| !s.trim().is_empty()),
        link_wait: runner::LINK_WAIT,
        cleanup: CleanupConfig::default(),
    }))
}

/// `RUST_LOG` if set and valid, else `info`, but never `tungstenite` at
/// `trace`: there it logs the content of every frame, so what is typed and
/// shown in a shell, and the URLs of the Incus sockets with their secrets.
/// A filter of its own, since any `RUST_LOG` directive could be more specific
/// than one added here.
fn log_filter<S>() -> impl Filter<S>
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    use tracing_subscriber::filter::FilterExt as _;
    let chosen = std::env::var("RUST_LOG")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| EnvFilter::try_new(s).ok())
        .unwrap_or_else(|| "info".into());
    let no_payloads = filter::filter_fn(|meta| {
        *meta.level() != tracing::Level::TRACE || !meta.target().starts_with("tungstenite")
    })
    // Else the hint of `chosen` is lost, and every disabled event gets here.
    .with_max_level_hint(LevelFilter::TRACE);
    chosen.and(no_payloads)
}

#[tokio::main]
async fn main() -> ExitCode {
    let log = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_filter(log_filter());
    tracing_subscriber::registry().with(log).init();
    match Cli::parse().command {
        Command::Enroll {
            token,
            state_dir,
            force,
        } => match async {
            let token = enroll::token_from_arg(&token, std::io::stdin().lock())?;
            enroll::enroll(&token, &state_dir, force).await
        }
        .await
        {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                tracing::error!("enrollment failed: {e:#}");
                ExitCode::FAILURE
            }
        },
        Command::Run {
            state_dir,
            incus_socket,
            shell_user,
            login_program,
            sftp_server,
            update_flake,
            update_target,
            update_incus_ui_input,
            allow_reboot,
            reboot_note,
            is_hub_host,
            disable_auto_firewall,
            link_file,
            undo_after,
            cleanup_keep,
            cleanup_weekly,
        } => {
            let update = match validate_update_flags(
                update_flake,
                update_target,
                update_incus_ui_input,
                allow_reboot,
                reboot_note,
            ) {
                Ok(config) => config.map(|config| UpdateConfig {
                    link_wait: Duration::from_secs(undo_after * 60),
                    cleanup: CleanupConfig {
                        keep: cleanup_keep,
                        automatic: cleanup_weekly,
                    },
                    ..config
                }),
                Err(e) => {
                    tracing::error!("{e:#}");
                    return ExitCode::FAILURE;
                }
            };
            let host_shell = match HostShell::login(login_program, &shell_user) {
                Ok(shell) => shell,
                Err(e) => {
                    tracing::error!("{e:#}");
                    return ExitCode::FAILURE;
                }
            };
            let state = match state::load(&state_dir) {
                Ok(Some(s)) => s,
                Ok(None) => {
                    // Exit 0 so systemd doesn't restart-loop on an unenrolled host.
                    tracing::info!("not enrolled; run `incus-ui-agent enroll <token>`");
                    return ExitCode::SUCCESS;
                }
                Err(e) => {
                    tracing::error!("loading state from {}: {e:#}", state_dir.display());
                    return ExitCode::FAILURE;
                }
            };
            tracing::info!(
                "HaruIncus agent {} (protocol {}), host {}, shell user {shell_user}",
                env!("CARGO_PKG_VERSION"),
                protocol::PROTOCOL_VERSION,
                state.hub.host_id
            );
            if !disable_auto_firewall {
                let fw_incus = Arc::new(incus::Incus::new(incus_socket.clone()));
                tokio::spawn(agent::firewall::run(fw_incus));
            }
            let ctx = Arc::new(Ctx {
                incus: incus::Incus::new(incus_socket),
                root: PathBuf::from("/"),
                host_shell,
                sftp_server,
                state_dir,
                update,
                is_hub_host,
                updates: agent::updates::Updates::new(),
                pulse: Pulse::new(link_file),
            });
            tokio::join!(
                ctx.pulse.watch(),
                link::run(state, ctx.clone()),
                ctx.updates
                    .clean_weekly(&ctx.state_dir, &ctx.root, ctx.update.as_ref()),
            );
            ExitCode::SUCCESS
        }
        Command::ApplyUpdate {
            state_dir,
            run_id,
            kind,
            scope,
            flake,
            target,
            incus_ui_input,
            generation,
            delete_generation,
            root,
            link_wait,
        } => {
            let args = ApplyArgs {
                state_dir,
                run_id,
                kind,
                scope,
                flake,
                target,
                incus_ui_input,
                generation,
                generations: delete_generation,
                root,
                link_wait: Duration::from_secs(link_wait),
            };
            match runner::apply(args, &ToolBins::default()).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    tracing::error!("apply-update failed: {e:#}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent::link::UpdateConfig;

    #[test]
    fn validate_update_flags_rejects_bad_target_and_disables_reboot_without_flake() {
        // Without --update-flake, allow_reboot is ignored and updates stay disabled.
        assert_eq!(
            validate_update_flags(None, None, "incus-ui".into(), true, Some("reflash".into()))
                .unwrap(),
            None
        );

        // --update-flake requires --update-target.
        assert!(
            validate_update_flags(
                Some(PathBuf::from("/etc/nixos")),
                None,
                "incus-ui".into(),
                false,
                None,
            )
            .is_err()
        );

        let long_name = "a".repeat(129);
        for bad in ["", "bad target", "a;rm", "../foo", long_name.as_str()] {
            assert!(
                validate_update_flags(
                    Some(PathBuf::from("/etc/nixos")),
                    Some(bad.into()),
                    "incus-ui".into(),
                    false,
                    None,
                )
                .is_err(),
                "expected bad target {bad:?} to fail"
            );
            assert!(
                validate_update_flags(
                    Some(PathBuf::from("/etc/nixos")),
                    Some("homelab".into()),
                    bad.into(),
                    false,
                    None,
                )
                .is_err(),
                "expected bad incus_ui_input {bad:?} to fail"
            );
        }

        assert_eq!(
            validate_update_flags(
                Some(PathBuf::from("/etc/nixos")),
                Some("phone-1.test_2".into()),
                "incus-ui".into(),
                true,
                Some("flash boot image".into()),
            )
            .unwrap(),
            Some(UpdateConfig {
                flake: PathBuf::from("/etc/nixos"),
                target: "phone-1.test_2".into(),
                incus_ui_input: "incus-ui".into(),
                allow_reboot: true,
                reboot_note: Some("flash boot image".into()),
                link_wait: runner::LINK_WAIT,
                cleanup: CleanupConfig::default(),
            })
        );
    }
}
