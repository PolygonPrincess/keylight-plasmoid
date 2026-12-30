use clap::Parser;
use keylight_core::config::ConfigStore;
use keylight_core::ipc::default_socket_path;
use keylightd::daemon::{Daemon, DaemonOptions};
use std::path::PathBuf;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "keylightd", about = "Native Rust daemon for Elgato Key Lights")]
struct Cli {
    /// Override the Unix socket path.
    #[arg(long)]
    socket: Option<PathBuf>,

    /// Override the config directory.
    #[arg(long)]
    config_dir: Option<PathBuf>,

    /// Disable mDNS discovery (useful for testing).
    #[arg(long)]
    no_mdns: bool,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let config_store = match cli.config_dir {
        Some(dir) => ConfigStore::from_dir(dir),
        None => ConfigStore::from_env()?,
    };
    let socket_path = cli.socket.unwrap_or_else(default_socket_path);

    let opts = DaemonOptions {
        socket_path,
        config_store,
        enable_mdns: !cli.no_mdns,
        ..DaemonOptions::default()
    };

    let daemon = Daemon::start(opts).await?;

    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            info!("received SIGINT, shutting down");
        }
        _ = sigterm.recv() => {
            info!("received SIGTERM, shutting down");
        }
    }

    daemon.shutdown();
    Ok(())
}
