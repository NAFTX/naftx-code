//! Links skills from one source of truth into each agent's skill directory.
//!
//! Existing entries are never overwritten or removed. Only the `skills/`
//! directories are touched; nothing else in an agent's home is opened.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::{ExtensionError, Result, skill};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Linked,
    AlreadyLinked,
    /// Something else already occupies the destination; it was left alone.
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncEntry {
    pub skill: String,
    pub destination: PathBuf,
    pub state: LinkState,
}

/// The shared, tool-neutral skill directory under a user's home.
pub fn user_source(user_home: &Path) -> PathBuf {
    user_home.join(".agents").join("skills")
}

pub fn default_targets(user_home: &Path) -> Vec<PathBuf> {
    [".claude", ".codex"]
        .iter()
        .map(|tool| user_home.join(tool).join("skills"))
        .collect()
}

/// Links every valid skill in `source` into each of `targets`.
pub fn sync_skills(source: &Path, targets: &[PathBuf]) -> Result<Vec<SyncEntry>> {
    let skills = skill::discover(source)?.skills;
    let mut entries = Vec::new();
    for target in targets {
        for found in &skills {
            let original =
                std::path::absolute(&found.dir).map_err(ExtensionError::io(&found.dir))?;
            let Some(dir_name) = original.file_name() else {
                continue;
            };
            let destination = target.join(dir_name);
            let state = link(&original, &destination)?;
            entries.push(SyncEntry {
                skill: found.name.clone(),
                destination,
                state,
            });
        }
    }
    Ok(entries)
}

fn link(original: &Path, destination: &Path) -> Result<LinkState> {
    match fs::symlink_metadata(destination) {
        Ok(_) => {
            // Canonical equality covers our own link and a target directory
            // that is itself a link to the source.
            let same = matches!(
                (fs::canonicalize(original), fs::canonicalize(destination)),
                (Ok(a), Ok(b)) if a == b
            );
            Ok(if same {
                LinkState::AlreadyLinked
            } else {
                LinkState::Conflict
            })
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent).map_err(ExtensionError::io(parent))?;
            }
            create_dir_link(original, destination).map_err(ExtensionError::io(destination))?;
            Ok(LinkState::Linked)
        }
        Err(err) => Err(ExtensionError::io(destination)(err)),
    }
}

#[cfg(unix)]
fn create_dir_link(original: &Path, destination: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(original, destination)
}

/// Symlinks need Developer Mode or elevation on Windows; a junction does not.
#[cfg(windows)]
fn create_dir_link(original: &Path, destination: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(original, destination)
        .or_else(|_| junction::create(original, destination))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_skill(root: &Path, name: &str) {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(skill::SKILL_FILE),
            format!("---\nname: {name}\ndescription: d\n---\n"),
        )
        .unwrap();
    }

    #[test]
    fn links_then_is_idempotent_and_never_overwrites() {
        let home = tempfile::tempdir().unwrap();
        let source = user_source(home.path());
        let targets = default_targets(home.path());
        write_skill(&source, "alpha");
        write_skill(&source, "beta");
        // A hand-written skill already occupies one destination.
        write_skill(&targets[1], "beta");
        fs::write(targets[1].join("beta").join("mine.txt"), "keep").unwrap();

        let first = sync_skills(&source, &targets).unwrap();
        let states: Vec<_> = first.iter().map(|e| e.state).collect();
        assert_eq!(
            states,
            [
                LinkState::Linked,
                LinkState::Linked,
                LinkState::Linked,
                LinkState::Conflict
            ]
        );
        assert!(targets[0].join("alpha").join(skill::SKILL_FILE).is_file());
        assert!(targets[1].join("beta").join("mine.txt").is_file());

        let second = sync_skills(&source, &targets).unwrap();
        assert_eq!(
            second
                .iter()
                .filter(|e| e.state == LinkState::AlreadyLinked)
                .count(),
            3
        );
    }
}
