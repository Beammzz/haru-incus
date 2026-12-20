use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use clap::{Parser, Subcommand};
use server::app::{AppState, router};
use server::clock::SystemClock;
use server::config::Config;
use server::{cli, db};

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

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Everything the hub creates (database, later key files) is private by default.
    // SAFETY: umask only sets the process file-creation mask and cannot fail.
    unsafe { libc::umask(0o077) };
    match Cli::parse().command {
        Command::Serve { config } => serve(&config).await,
        Command::Admin {
            command: AdminCommand::Init { config },
        } => cli::admin_init(&Config::load(&config)?).await,
    }
}

async fn serve(path: &std::path::Path) -> anyhow::Result<()> {
    let config = Config::load(path)?;
    let db = db::open(&config.data_dir).await?;
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("binding {}", config.bind))?;
    eprintln!(
        "incus-ui {} listening on {}",
        env!("CARGO_PKG_VERSION"),
        config.bind
    );
    let app = router(AppState {
        config: Arc::new(config),
        clock: Arc::new(SystemClock),
        db,
    });
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .context("serving")
}
