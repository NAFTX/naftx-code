//! `naftx <path>`: open a project in the desktop app.

use std::env::consts::EXE_SUFFIX;
use std::io::IsTerminal as _;
use std::path::Path;
use std::process::Command;

use anyhow::{Context as _, Result};
use naftx_core::fsutil;
use naftx_protocol::client::{ensure_daemon, spawn_detached};

pub fn run(home: &Path, path: &Path) -> Result<()> {
    let project = fsutil::canonical_dir(path)?.display().to_string();
    let client = ensure_daemon(home)?;
    let inspection = client.inspect_project(&project)?;
    if !inspection.trusted {
        super::trust::print_inspection(&inspection);
        if !std::io::stdin().is_terminal() {
            anyhow::bail!(
                "project is untrusted: {}; run `naftx trust {}` first",
                inspection.project_path,
                inspection.project_path
            );
        }
        if !super::trust::prompt_confirm()? {
            println!("Not trusted; cancelled.");
            return Ok(());
        }
        let trusted = client.trust_project(&inspection.project_path)?;
        println!("Trusted {}", trusted.project_path);
    }
    // Threads arrive most recently active first.
    let existing = client
        .threads()?
        .into_iter()
        .find(|thread| thread.project_path == project);
    let thread = match existing {
        Some(thread) => thread,
        None => client.create_thread("", &project)?,
    };
    println!("Thread `{}` ({})", thread.title, thread.id);
    println!("Project {}", thread.project_path);

    if !launch_desktop(&thread.id)? {
        println!(
            "naftx-desktop is not installed beside naftx; the daemon is at {}",
            client.base_url()
        );
    }
    Ok(())
}

/// False if there is no desktop executable next to this one.
fn launch_desktop(thread_id: &str) -> Result<bool> {
    let current = std::env::current_exe().context("cannot locate the naftx executable")?;
    let desktop = current.with_file_name(format!("naftx-desktop{EXE_SUFFIX}"));
    if !desktop.is_file() {
        return Ok(false);
    }
    let mut command = Command::new(&desktop);
    command.args(["--thread", thread_id]);
    spawn_detached(&mut command)
        .with_context(|| format!("could not start {}", desktop.display()))?;
    Ok(true)
}
