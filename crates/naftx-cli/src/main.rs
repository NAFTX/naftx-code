//! The `naftx` command line interface.

mod commands;

use std::path::PathBuf;

use anyhow::{Context as _, Result};
use clap::{CommandFactory as _, Parser, Subcommand};
use naftx_protocol::discovery;

#[derive(Debug, Parser)]
#[command(name = "naftx", version, about = "Local-first AI coding orchestrator")]
#[command(args_conflicts_with_subcommands = true)]
struct Cli {
    /// Open a project directory, for example `naftx .`
    path: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run naftxd in the foreground until stopped, or control a running one.
    Daemon(commands::daemon::Args),
    /// Pair a phone or another client by QR code.
    Pair(commands::pair::Args),
    /// Manage MCP servers and their keychain secrets.
    #[command(subcommand)]
    Mcp(commands::mcp::Command),
    /// Inspect and sync Agent Skills.
    #[command(subcommand)]
    Skill(commands::skill::Command),
    /// Inspect, grant, list, or revoke project trust for agents.
    Trust(commands::trust::Args),
}

fn naftx_home() -> Result<PathBuf> {
    discovery::home_dir().context("could not determine a home directory; set NAFTX_HOME")
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match (cli.command, cli.path) {
        (Some(Command::Daemon(args)), _) => commands::daemon::run(&naftx_home()?, args),
        (Some(Command::Pair(args)), _) => commands::pair::run(&naftx_home()?, args),
        (Some(Command::Mcp(command)), _) => commands::mcp::run(&naftx_home()?, command),
        (Some(Command::Skill(command)), _) => commands::skill::run(command),
        (Some(Command::Trust(args)), _) => commands::trust::run(&naftx_home()?, args),
        (None, Some(path)) => commands::open::run(&naftx_home()?, &path),
        (None, None) => {
            Cli::command().print_help()?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(args).unwrap_or_else(|err| panic!("{args:?}: {err}"))
    }

    #[test]
    fn definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_the_documented_forms() {
        let open = parse(&["naftx", "."]);
        assert_eq!(open.path, Some(PathBuf::from(".")));
        assert!(open.command.is_none());

        for args in [
            &["naftx", "daemon"][..],
            &["naftx", "daemon", "--port", "0"],
            &["naftx", "daemon", "stop"],
            &["naftx", "pair"],
            &["naftx", "pair", "--url", "https://box.example"],
            &["naftx", "pair", "revoke", "abc"],
            &["naftx", "mcp", "list"],
            &["naftx", "mcp", "secret", "set", "github", "GITHUB_TOKEN"],
            &["naftx", "skill", "sync"],
            &["naftx", "trust"],
            &["naftx", "trust", "."],
            &["naftx", "trust", "--yes"],
            &["naftx", "trust", ".", "--yes"],
            &["naftx", "trust", "list"],
            &["naftx", "trust", "revoke", "."],
        ] {
            assert!(parse(args).command.is_some(), "{args:?}");
        }
    }

    #[test]
    fn mcp_add_passes_flags_after_the_separator_to_the_server() {
        let cli = parse(&[
            "naftx",
            "mcp",
            "add",
            "gh",
            "--secret-env",
            "GITHUB_TOKEN",
            "--",
            "npx",
            "-y",
            "pkg",
        ]);
        let Some(Command::Mcp(commands::mcp::Command::Add { command, .. })) = cli.command else {
            panic!("not an add command");
        };
        assert_eq!(command, ["npx", "-y", "pkg"]);
    }
}
