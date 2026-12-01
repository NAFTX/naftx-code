//! `naftx skill`: list, show and sync Agent Skills.

use std::path::PathBuf;

use anyhow::{Context as _, Result};
use clap::Subcommand;
use naftx_extensions::skill::{self, Discovery, SkillMeta};
use naftx_extensions::sync::{self, LinkState};

#[derive(Debug, Subcommand)]
pub enum Command {
    /// List skills from `./.agents/skills` and `~/.agents/skills`.
    List,
    /// Print a skill's instructions and bundled files.
    Show { name: String },
    /// Link skills into `~/.claude/skills` and `~/.codex/skills`.
    Sync {
        /// Source directory [default: ~/.agents/skills]
        #[arg(long)]
        from: Option<PathBuf>,
    },
}

fn user_home() -> Result<PathBuf> {
    std::env::home_dir().context("could not determine your home directory")
}

/// Project skills first, so they take precedence over user skills.
fn discover_all() -> Result<Discovery> {
    let mut all = Discovery::default();
    let roots = [
        PathBuf::from(".agents").join("skills"),
        sync::user_source(&user_home()?),
    ];
    for root in roots {
        let found = skill::discover(&root)?;
        all.errors.extend(found.errors);
        for candidate in found.skills {
            if !all.skills.iter().any(|s| s.name == candidate.name) {
                all.skills.push(candidate);
            }
        }
    }
    Ok(all)
}

fn show(meta: &SkillMeta) -> Result<()> {
    println!("# {}\n{}\n", meta.name, meta.description);
    println!("{}", skill::load_instructions(meta)?);
    for resource in skill::list_resources(meta)? {
        println!("resource: {}", resource.display());
    }
    Ok(())
}

pub fn run(command: Command) -> Result<()> {
    match command {
        Command::List => {
            let found = discover_all()?;
            for meta in &found.skills {
                println!("{}: {}", meta.name, meta.description);
            }
            for error in &found.errors {
                eprintln!("warning: {error}");
            }
        }
        Command::Show { name } => {
            let found = discover_all()?;
            let meta = found
                .skills
                .iter()
                .find(|meta| meta.name == name)
                .with_context(|| format!("no skill named `{name}`"))?;
            show(meta)?;
        }
        Command::Sync { from } => {
            let home = user_home()?;
            let source = from.unwrap_or_else(|| sync::user_source(&home));
            let entries = sync::sync_skills(&source, &sync::default_targets(&home))?;
            if entries.is_empty() {
                println!("No skills found in {}", source.display());
            }
            for entry in entries {
                let state = match entry.state {
                    LinkState::Linked => "linked",
                    LinkState::AlreadyLinked => "up to date",
                    LinkState::Conflict => "skipped (already exists)",
                };
                println!("{state}: {}", entry.destination.display());
            }
        }
    }
    Ok(())
}
