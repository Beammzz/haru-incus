use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use agent::host_shell::HostShell;
use agent::link::{self, Ctx};
use agent::{enroll, incus, state};
use clap::{Parser, Subcommand};
use tracing::level_filters::LevelFilter;
use tracing_subscriber::layer::{Filter, Layer as _, SubscriberExt as _};
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{EnvFilter, filter, registry::LookupSpan};

#[derive(Parser)]
#[command(name = "incus-ui-agent", version, about = "incus-ui per-host agent")]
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
    },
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
        } => {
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
                "incus-ui-agent {} (protocol {}), host {}, shell user {shell_user}",
                env!("CARGO_PKG_VERSION"),
                protocol::PROTOCOL_VERSION,
                state.hub.host_id
            );
            let ctx = Arc::new(Ctx {
                incus: incus::Incus::new(incus_socket),
                root: PathBuf::from("/"),
                host_shell,
            });
            link::run(state, ctx).await;
            ExitCode::SUCCESS
        }
    }
}
