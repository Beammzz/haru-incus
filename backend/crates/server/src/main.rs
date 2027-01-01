use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use axum::serve::ListenerExt as _;
use clap::{Parser, Subcommand};
use server::agents::{identity, listener};
use server::app::{AppState, router};
use server::clock::SystemClock;
use server::config::Config;
use server::{cli, db, instances, listen, metrics, watchdog};
use tokio::signal::unix::{SignalKind, signal};
use tracing::level_filters::LevelFilter;
use tracing_subscriber::layer::{Filter, Layer as _, SubscriberExt as _};
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{EnvFilter, filter, registry::LookupSpan};

#[derive(Parser)]
#[command(name = "incus-ui", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the hub.
    Serve {
        /// Path to the TOML config file.
        #[arg(long)]
        config: PathBuf,
    },
    /// Print the OpenAPI description of the app API (JSON) to stdout.
    Openapi,
    /// Administrative commands, run on the hub host.
    Admin {
        #[command(subcommand)]
        command: AdminCommand,
    },
}

#[derive(Subcommand)]
enum AdminCommand {
    /// Create the user: asks for a username and password, shows a TOTP QR code.
    Init {
        /// Path to the TOML config file.
        #[arg(long)]
        config: PathBuf,
    },
    /// Give the user a new password and TOTP secret, and sign out everywhere.
    ResetLogin {
        /// Path to the TOML config file.
        #[arg(long)]
        config: PathBuf,
    },
    /// Copy the database and the hub's certificate while the hub runs.
    Backup {
        /// Path to the TOML config file.
        #[arg(long)]
        config: PathBuf,
        /// An existing directory; each backup gets its own in it.
        #[arg(long)]
        to: PathBuf,
        /// How many of the newest backups to keep there.
        #[arg(long, default_value_t = 14)]
        keep: usize,
    },
    /// End every session, such as one on a lost phone.
    SignOutAll {
        /// Path to the TOML config file.
        #[arg(long)]
        config: PathBuf,
    },
}

/// `RUST_LOG` if set and valid, else `info`, but never `tungstenite` at
/// `trace`: there it logs the content of every frame, so what is typed and
/// shown in a shell, and the headers and URLs of handshakes.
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
async fn main() -> anyhow::Result<()> {
    // Logs go to stderr (the journal); stdout is for command output such as `openapi`.
    let log = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_filter(log_filter());
    tracing_subscriber::registry().with(log).init();
    // Everything the hub creates (database, later key files) is private by default.
    // SAFETY: umask only sets the process file-creation mask and cannot fail.
    unsafe { libc::umask(0o077) };
    match Cli::parse().command {
        Command::Serve { config } => serve(&config).await,
        Command::Openapi => {
            print!("{}", server::openapi::spec_json());
            Ok(())
        }
        Command::Admin { command } => match command {
            AdminCommand::Init { config } => cli::admin_init(&Config::load(&config)?).await,
            AdminCommand::ResetLogin { config } => {
                cli::admin_reset_login(&Config::load(&config)?).await
            }
            AdminCommand::Backup { config, to, keep } => {
                cli::admin_backup(&Config::load(&config)?, &to, keep).await
            }
            AdminCommand::SignOutAll { config } => {
                cli::admin_sign_out_all(&Config::load(&config)?).await
            }
        },
    }
}

async fn serve(path: &std::path::Path) -> anyhow::Result<()> {
    let config = Config::load(path)?;
    // From the start: an address can take minutes to be there.
    let starting = watchdog::spawn(None);
    let db = db::open(&config.data_dir).await?;
    let identity = identity::load_or_create(&config.data_dir, &config.agent_urls)?;
    let listener = listen::bind(config.bind).await?;
    let agent_listener = listen::bind(config.agent_bind).await?;
    tracing::info!(
        "HaruIncus hub {} listening on {} (agents on {}, hub fingerprint {})",
        env!("CARGO_PKG_VERSION"),
        config.bind,
        config.agent_bind,
        identity.fingerprint
    );
    let state = AppState::new(config, Arc::new(SystemClock), db, identity);
    instances::cache::spawn(state.clone());
    state.updates.spawn();
    metrics::spawn(state.clone());
    starting.abort();
    watchdog::spawn(Some(state.db.clone()));
    let web = axum::serve(
        // A key pressed in a shell, and its echo, shouldn't wait for more.
        listener.tap_io(|tcp| {
            let _ = tcp.set_nodelay(true);
        }),
        router(state.clone()).into_make_service_with_connect_info::<SocketAddr>(),
    );
    let serving = async {
        tokio::try_join!(
            async { web.await.context("serving the web listener") },
            listener::serve(agent_listener, state.clone()),
        )?;
        Ok(())
    };
    let stop = async { stop_asked().await.context("listening for signals") };
    metrics::serve_until(&state, serving, stop).await
}

/// Wait until the service manager, or Ctrl-C, asks the hub to stop.
async fn stop_asked() -> std::io::Result<()> {
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    Ok(())
}
