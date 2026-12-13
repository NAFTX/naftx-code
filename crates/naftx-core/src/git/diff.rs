//! Structured diffs: files, hunks and numbered lines, with size limits.

use git2::{Delta, DiffFindOptions, DiffOptions, Patch, Repository, Tree};

use super::Result;

/// Files beyond this are left out of a diff.
const MAX_FILES: usize = 3000;
/// Lines, summed over every hunk of every file, that a diff carries. A file
/// that would go over is listed with its counts but without hunks.
const MAX_LINES: usize = 20_000;
/// Longer lines are cut.
const MAX_LINE_BYTES: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChange {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    /// Without its line ending.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// For example `@@ -1,3 +1,4 @@ fn main()`.
    pub header: String,
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// The path after the change, or before it for a deleted file.
    pub path: String,
    /// Set for renames and copies.
    pub old_path: Option<String>,
    pub change: FileChange,
    pub binary: bool,
    pub additions: u32,
    pub deletions: u32,
    pub hunks: Vec<Hunk>,
    /// Hunks were left out or cut short to keep the diff small.
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diff {
    /// The commit compared from; `None` for an empty tree.
    pub from: Option<String>,
    /// The commit compared to; `None` for the files on disk.
    pub to: Option<String>,
    pub files: Vec<FileDiff>,
    pub additions: u32,
    pub deletions: u32,
    /// Some files or hunks were left out.
    pub truncated: bool,
}

fn options() -> DiffOptions {
    let mut options = DiffOptions::new();
    options
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .show_untracked_content(true)
        .include_typechange(true)
        .ignore_submodules(true);
    options
}

fn finish(mut diff: git2::Diff<'_>, hunks: bool) -> Result<Diff> {
    diff.find_similar(Some(
        DiffFindOptions::new().renames(true).for_untracked(true),
    ))?;
    build(&diff, hunks)
}

/// From `old` to `new`; `None` stands for an empty tree.
pub fn between(
    repo: &Repository,
    old: Option<&Tree<'_>>,
    new: Option<&Tree<'_>>,
    hunks: bool,
) -> Result<Diff> {
    let diff = repo.diff_tree_to_tree(old, new, Some(&mut options()))?;
    finish(diff, hunks)
}

/// From `old` to the files on disk, untracked ones included.
pub fn to_workdir(repo: &Repository, old: Option<&Tree<'_>>, hunks: bool) -> Result<Diff> {
    let diff = repo.diff_tree_to_workdir_with_index(old, Some(&mut options()))?;
    finish(diff, hunks)
}

fn count(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn path_of(file: git2::DiffFile<'_>) -> Option<String> {
    file.path()
        .map(|path| path.to_string_lossy().replace('\\', "/"))
}

fn text(content: &[u8]) -> (String, bool) {
    let content = content.strip_suffix(b"\n").unwrap_or(content);
    let content = content.strip_suffix(b"\r").unwrap_or(content);
    let mut text = String::from_utf8_lossy(content).into_owned();
    if text.len() <= MAX_LINE_BYTES {
        return (text, false);
    }
    let mut end = MAX_LINE_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    (text, true)
}

fn hunks_of(patch: &Patch<'_>) -> Result<(Vec<Hunk>, bool)> {
    let mut hunks = Vec::with_capacity(patch.num_hunks());
    let mut cut = false;
    for index in 0..patch.num_hunks() {
        let (hunk, total) = patch.hunk(index)?;
        let mut lines = Vec::with_capacity(total);
        for line_index in 0..total {
            let line = patch.line_in_hunk(index, line_index)?;
            let kind = match line.origin() {
                ' ' => LineKind::Context,
                '+' => LineKind::Added,
                '-' => LineKind::Removed,
                // End-of-file newline markers.
                _ => continue,
            };
            let (text, shortened) = text(line.content());
            cut |= shortened;
            lines.push(DiffLine {
                kind,
                old_line: line.old_lineno(),
                new_line: line.new_lineno(),
                text,
            });
        }
        hunks.push(Hunk {
            header: text(hunk.header()).0,
            old_start: hunk.old_start(),
            old_lines: hunk.old_lines(),
            new_start: hunk.new_start(),
            new_lines: hunk.new_lines(),
            lines,
        });
    }
    Ok((hunks, cut))
}

fn build(diff: &git2::Diff<'_>, with_hunks: bool) -> Result<Diff> {
    let mut result = Diff::default();
    let mut budget = MAX_LINES;
    for index in 0..diff.deltas().len() {
        if result.files.len() == MAX_FILES {
            result.truncated = true;
            break;
        }
        let Some(patch) = Patch::from_diff(diff, index)? else {
            continue;
        };
        let delta = patch.delta();
        let change = match delta.status() {
            Delta::Added | Delta::Untracked => FileChange::Added,
            Delta::Deleted => FileChange::Deleted,
            Delta::Renamed => FileChange::Renamed,
            Delta::Copied => FileChange::Copied,
            Delta::Typechange => FileChange::TypeChanged,
            Delta::Modified => FileChange::Modified,
            _ => continue,
        };
        let new_path = path_of(delta.new_file());
        let old_path = path_of(delta.old_file());
        let path = match change {
            FileChange::Deleted => old_path.clone(),
            _ => new_path.or_else(|| old_path.clone()),
        }
        .unwrap_or_default();
        let old_path = matches!(change, FileChange::Renamed | FileChange::Copied)
            .then_some(old_path)
            .flatten();
        let binary = delta.flags().is_binary();
        let (_, additions, deletions) = patch.line_stats()?;
        let mut file = FileDiff {
            path,
            old_path,
            change,
            binary,
            additions: count(additions),
            deletions: count(deletions),
            hunks: Vec::new(),
            truncated: false,
        };
        if with_hunks && !binary {
            let size: usize = (0..patch.num_hunks())
                .map(|hunk| patch.num_lines_in_hunk(hunk).unwrap_or(0))
                .sum();
            if size > budget {
                file.truncated = true;
            } else {
                budget -= size;
                let (hunks, cut) = hunks_of(&patch)?;
                file.hunks = hunks;
                file.truncated = cut;
            }
        }
        result.truncated |= file.truncated;
        result.additions = result.additions.saturating_add(file.additions);
        result.deletions = result.deletions.saturating_add(file.deletions);
        result.files.push(file);
    }
    Ok(result)
}
