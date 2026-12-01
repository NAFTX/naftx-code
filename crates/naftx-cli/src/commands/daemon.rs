use std::path::Path;

use anyhow::Result;
use clap::Subcommand;
use naftx_protocol::client::connect_local;
use naftx_protocol::{discovery, server};

#[derive(Debug, clap::Args)]
pub struct Args {
    /// Loopback port [default: $NAFTX_PORT or 4747]
    #[arg(long)]
    port: Option<u16>,
    /// Passed by clients that start the daemon themselves: stop with the apps.
    #[arg(long, hide = true)]
    managed: bool,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Show whether the daemon is running.
    Status,
    /// Stop the running daemon and its agent sessions.
    Stop,
}

pub fn run(home: &Path, args: Args) -> Result<()> {
    match args.action {
        None => {
            let port = args.port.unwrap_or_else(discovery::default_port);
            server::run_blocking(home, port, args.managed)?;
        }
        Some(Action::Status) => {
            let client = connect_local(home)?;
            let health = client.health()?;
            println!(
                "naftxd {} is running at {}",
                health.version,
                client.base_url()
            );
        }
        Some(Action::Stop) => {
            connect_local(home)?.shutdown()?;
            println!("naftxd is stopping");
        }
    }
    Ok(())
}
