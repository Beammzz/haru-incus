use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use clap::{Parser, Subcommand};
use server::agents::{identity, listener};
use server::app::{AppState, router};
use server::clock::SystemClock;
use server::config::Config;
use server::{cli, db, instances};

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
}

/// `RUST_LOG` if set and valid, else `info`.
fn log_filter() -> tracing_subscriber::EnvFilter {
    std::env::var("RUST_LOG")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| tracing_subscriber::EnvFilter::try_new(s).ok())
        .unwrap_or_else(|| "info".into())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Logs go to stderr (the journal); stdout is for command output such as `openapi`.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_env_filter(log_filter())
        .init();
    // Everything the hub creates (database, later key files) is private by default.
    // SAFETY: umask only sets the process file-creation mask and cannot fail.
    unsafe { libc::umask(0o077) };
    match Cli::parse().command {
        Command::Serve { config } => serve(&config).await,
        Command::Openapi => {
            print!("{}", server::openapi::spec_json());
            Ok(())
        }
        Command::Admin {
            command: AdminCommand::Init { config },
        } => cli::admin_init(&Config::load(&config)?).await,
    }
}

async fn serve(path: &std::path::Path) -> anyhow::Result<()> {
    let config = Config::load(path)?;
    let db = db::open(&config.data_dir).await?;
    let identity = identity::load_or_create(&config.data_dir, &config.agent_urls)?;
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("binding {}", config.bind))?;
    let agent_listener = tokio::net::TcpListener::bind(config.agent_bind)
        .await
        .with_context(|| format!("binding {}", config.agent_bind))?;
    tracing::info!(
        "incus-ui {} listening on {} (agents on {}, hub fingerprint {})",
        env!("CARGO_PKG_VERSION"),
        config.bind,
        config.agent_bind,
        identity.fingerprint
    );
    let state = AppState::new(config, Arc::new(SystemClock), db, identity);
    instances::cache::spawn(state.clone());
    let web = axum::serve(
        listener,
        router(state.clone()).into_make_service_with_connect_info::<SocketAddr>(),
    );
    tokio::try_join!(
        async { web.await.context("serving the web listener") },
        listener::serve(agent_listener, state),
    )?;
    Ok(())
}
