//! `naftx mcp`: server definitions in `mcp.toml`, secrets in the OS keychain.

use std::io::{IsTerminal as _, Read as _};
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use naftx_extensions::mcp::{CONFIG_FILE, KeyringStore, McpConfig, McpServer, SecretStore};

#[derive(Debug, Subcommand)]
pub enum Command {
    /// List configured servers.
    List,
    /// Add a stdio server: `naftx mcp add <name> [options] -- <command> [args]`
    Add {
        name: String,
        /// A non-secret variable, stored in plaintext.
        #[arg(long, value_name = "KEY=VALUE")]
        env: Vec<String>,
        /// A variable whose value is kept in the OS keychain.
        #[arg(long, value_name = "KEY")]
        secret_env: Vec<String>,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Remove a server and its keychain secrets.
    Remove { name: String },
    /// Manage a server's secrets.
    #[command(subcommand)]
    Secret(SecretCommand),
}

#[derive(Debug, Subcommand)]
pub enum SecretCommand {
    /// Store a value read from a hidden prompt or standard input.
    Set { server: String, var: String },
    /// Delete a stored value.
    Delete { server: String, var: String },
}

/// Never accepted as an argument, which would land in shell history.
fn read_secret(var: &str) -> Result<String> {
    let value = if std::io::stdin().is_terminal() {
        rpassword::prompt_password(format!("Value for {var}: "))?
    } else {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text)?;
        text.trim_end_matches(['\r', '\n']).to_owned()
    };
    if value.is_empty() {
        bail!("no value provided");
    }
    Ok(value)
}

fn parse_env(pair: &str) -> Result<(String, String)> {
    let (key, value) = pair
        .split_once('=')
        .filter(|(key, _)| !key.is_empty())
        .with_context(|| format!("expected KEY=VALUE, got `{pair}`"))?;
    Ok((key.to_owned(), value.to_owned()))
}

pub fn run(home: &Path, command: Command) -> Result<()> {
    let path = home.join(CONFIG_FILE);
    let mut config = McpConfig::load(&path)?;
    let secrets = KeyringStore;
    match command {
        Command::List => {
            for (name, server) in &config.servers {
                println!("{name}: {} {}", server.command, server.args.join(" "));
                for var in &server.secret_env {
                    println!("  secret {var}");
                }
            }
        }
        Command::Add {
            name,
            env,
            secret_env,
            mut command,
        } => {
            let args = command.split_off(1.min(command.len()));
            let server = McpServer {
                command: command.pop().context("missing command")?,
                args,
                env: env.iter().map(|p| parse_env(p)).collect::<Result<_>>()?,
                secret_env: secret_env.into_iter().collect(),
            };
            let pending: Vec<_> = server.secret_env.iter().cloned().collect();
            config.add(&name, server)?;
            config.save(&path)?;
            println!("Added {name}");
            for var in pending {
                println!("Store its secret with: naftx mcp secret set {name} {var}");
            }
        }
        Command::Remove { name } => {
            let removed = config.remove(&name)?;
            for var in &removed.secret_env {
                secrets.delete(&name, var)?;
            }
            config.save(&path)?;
            println!("Removed {name}");
        }
        Command::Secret(SecretCommand::Set { server, var }) => {
            let mut entry = config.server(&server)?.clone();
            if entry.env.contains_key(&var) {
                bail!("`{var}` is already a plaintext variable of `{server}`");
            }
            secrets.set(&server, &var, &read_secret(&var)?)?;
            if entry.secret_env.insert(var.clone()) {
                config.servers.insert(server.clone(), entry);
                config.save(&path)?;
            }
            println!("Stored {var} for {server} in the OS keychain");
        }
        Command::Secret(SecretCommand::Delete { server, var }) => {
            config.server(&server)?;
            secrets.delete(&server, &var)?;
            println!("Deleted {var} for {server}");
        }
    }
    Ok(())
}
