//! Project trust policy: path normalization and project-local config inspection.
//!
//! Agents load hooks, MCP servers, permissions and instructions from inside a
//! project directory. Before an agent starts in a project, the user must
//! explicitly trust that project on this machine. Inspection reads only files
//! inside the project root and never touches user-level config (`~/.claude`,
//! `~/.codex`).

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value as JsonValue;

use crate::fsutil;

const MAX_INSPECT_FILE_BYTES: u64 = 1024 * 1024;
const MAX_DIR_ENTRIES: usize = 200;
const MAX_CODEX_DEPTH: usize = 4;

const INSTRUCTION_FILES: &[&str] = &[
    "CLAUDE.md",
    "CLAUDE.local.md",
    ".claude/CLAUDE.md",
    "AGENTS.md",
    "AGENTS.override.md",
];

const CLAUDE_SETTINGS_FILES: &[&str] = &[".claude/settings.json", ".claude/settings.local.json"];

#[derive(Debug, thiserror::Error)]
pub enum TrustError {
    #[error("cannot resolve project directory {}: {reason}", path.display())]
    InvalidPath { path: PathBuf, reason: String },
    #[error("{} is not a directory", .0.display())]
    NotDirectory(PathBuf),
    #[error("I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// A project the user has explicitly trusted on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedProject {
    pub project_path: String,
    pub trusted_at_ms: i64,
}

/// A hook declared in project settings that can run commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookEntry {
    pub source_file: String,
    pub event: String,
    pub commands: Vec<String>,
    /// True for hooks that execute automatically when an agent starts (e.g. `SessionStart`).
    pub runs_on_start: bool,
}

/// An MCP server declared inside the project (`.mcp.json` or `.codex/config.toml`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectMcpServer {
    pub source_file: String,
    pub name: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
}

/// A `permissions.allow` rule declared in project settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRule {
    pub source_file: String,
    pub rule: String,
}

/// What an agent would load from a project directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectInspection {
    pub project_path: String,
    pub trusted: bool,
    pub trusted_at_ms: Option<i64>,
    pub has_executable_config: bool,
    pub settings_files: Vec<String>,
    pub hooks: Vec<HookEntry>,
    pub permission_allows: Vec<PermissionRule>,
    pub mcp_servers: Vec<ProjectMcpServer>,
    pub instruction_files: Vec<String>,
    pub claude_agents: Vec<String>,
    pub claude_commands: Vec<String>,
    pub claude_skills: Vec<String>,
    pub codex_files: Vec<String>,
    pub warnings: Vec<String>,
}

impl ProjectInspection {
    pub fn is_empty(&self) -> bool {
        self.settings_files.is_empty()
            && self.hooks.is_empty()
            && self.permission_allows.is_empty()
            && self.mcp_servers.is_empty()
            && self.instruction_files.is_empty()
            && self.claude_agents.is_empty()
            && self.claude_commands.is_empty()
            && self.claude_skills.is_empty()
            && self.codex_files.is_empty()
            && self.warnings.is_empty()
    }
}

/// Resolves an existing project directory to its canonical path, stripping the
/// Windows `\\?\` verbatim prefix.
pub fn canonical_project_dir(path: &Path) -> Result<PathBuf, TrustError> {
    if path.as_os_str().is_empty() {
        return Err(TrustError::InvalidPath {
            path: path.to_path_buf(),
            reason: "path must not be empty".to_owned(),
        });
    }
    let canonical = fs::canonicalize(path).map_err(|err| TrustError::InvalidPath {
        path: path.to_path_buf(),
        reason: err.to_string(),
    })?;
    if !canonical.is_dir() {
        return Err(TrustError::NotDirectory(path.to_path_buf()));
    }
    Ok(strip_verbatim_prefix(canonical))
}

/// Normalizes a path into a canonical lookup key for the trust table.
///
/// Strips Windows `\\?\` prefixes and, on Windows, normalizes separators,
/// trailing backslashes, and letter case.
pub fn normalize_path_key(path: &Path) -> String {
    normalize_path_key_for_os(&path.to_string_lossy(), cfg!(windows))
}

/// Checks whether `candidate` is inside `parent` (strictly below it), using
/// platform-appropriate path normalization.
pub fn is_under_dir(candidate: &Path, parent: &Path) -> bool {
    let candidate_key = normalize_path_key(candidate);
    let parent_key = normalize_path_key(parent);
    is_under_key(&candidate_key, &parent_key, cfg!(windows))
}

fn is_under_key(candidate_key: &str, parent_key: &str, is_windows: bool) -> bool {
    let sep = if is_windows { '\\' } else { '/' };
    let Some(rest) = candidate_key.strip_prefix(parent_key) else {
        return false;
    };
    if parent_key.ends_with(sep) {
        !rest.is_empty()
    } else {
        rest.starts_with(sep) && rest.len() > 1
    }
}

pub(crate) fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let Some(s) = path.to_str() else {
        return path;
    };
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\")
        && rest.as_bytes().get(1) == Some(&b':')
    {
        return PathBuf::from(rest);
    }
    path
}

fn normalize_path_key_for_os(raw: &str, is_windows: bool) -> String {
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if rest.as_bytes().get(1) == Some(&b':') {
            rest.to_owned()
        } else {
            raw.to_owned()
        }
    } else {
        raw.to_owned()
    };

    if is_windows {
        let mut normalized = stripped.replace('/', "\\");
        let is_unc = normalized.starts_with(r"\\");
        let mut collapsed = String::with_capacity(normalized.len());
        let mut prev_sep = false;
        for (i, ch) in normalized.char_indices() {
            if ch == '\\' {
                if (is_unc && i < 2) || !prev_sep {
                    collapsed.push(ch);
                }
                prev_sep = true;
            } else {
                collapsed.push(ch);
                prev_sep = false;
            }
        }
        normalized = collapsed;
        while normalized.ends_with('\\') && !is_windows_root(&normalized) {
            normalized.pop();
        }
        normalized.to_lowercase()
    } else {
        let mut collapsed = String::with_capacity(stripped.len());
        let mut prev_sep = false;
        for ch in stripped.chars() {
            if ch == '/' {
                if !prev_sep {
                    collapsed.push(ch);
                }
                prev_sep = true;
            } else {
                collapsed.push(ch);
                prev_sep = false;
            }
        }
        while collapsed.len() > 1 && collapsed.ends_with('/') {
            collapsed.pop();
        }
        collapsed
    }
}

fn is_windows_root(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() == 3 && bytes[1] == b':' && bytes[2] == b'\\') || path == r"\\"
}

/// Inspects a project directory and reports what an agent would load from it.
///
/// Only files inside `project_root` are read. Symlinks pointing outside
/// `project_root` are flagged as warnings and never followed for reading.
pub fn inspect_project(
    project_root: &Path,
    trusted: Option<i64>,
) -> Result<ProjectInspection, TrustError> {
    let canonical_root = canonical_project_dir(project_root)?;
    let root_key = normalize_path_key(&canonical_root);

    let mut inspection = ProjectInspection {
        project_path: canonical_root.display().to_string(),
        trusted: trusted.is_some(),
        trusted_at_ms: trusted,
        has_executable_config: false,
        settings_files: Vec::new(),
        hooks: Vec::new(),
        permission_allows: Vec::new(),
        mcp_servers: Vec::new(),
        instruction_files: Vec::new(),
        claude_agents: Vec::new(),
        claude_commands: Vec::new(),
        claude_skills: Vec::new(),
        codex_files: Vec::new(),
        warnings: Vec::new(),
    };

    for rel in CLAUDE_SETTINGS_FILES {
        inspect_claude_settings(&canonical_root, &root_key, rel, &mut inspection);
    }

    inspect_mcp_json(&canonical_root, &root_key, &mut inspection);

    for rel in INSTRUCTION_FILES {
        if let Some(resolved) =
            safe_existing_file(&canonical_root, &root_key, rel, &mut inspection.warnings)
            && resolved.is_file()
        {
            inspection.instruction_files.push((*rel).to_owned());
        }
    }

    inspection.claude_agents = list_dir_entries(
        &canonical_root,
        &root_key,
        ".claude/agents",
        &mut inspection.warnings,
    );
    inspection.claude_commands = list_dir_entries(
        &canonical_root,
        &root_key,
        ".claude/commands",
        &mut inspection.warnings,
    );
    inspection.claude_skills = list_dir_entries(
        &canonical_root,
        &root_key,
        ".claude/skills",
        &mut inspection.warnings,
    );

    inspect_codex_dir(&canonical_root, &root_key, &mut inspection);

    inspection.has_executable_config = !inspection.hooks.is_empty()
        || !inspection.permission_allows.is_empty()
        || !inspection.mcp_servers.is_empty()
        || !inspection.warnings.is_empty();

    Ok(inspection)
}

/// Resolves `rel` inside `root` only if it exists and stays inside `root` after
/// canonicalization. Symlinks escaping `root` produce a warning and `None`.
fn safe_existing_path(
    root: &Path,
    root_key: &str,
    rel: &str,
    warnings: &mut Vec<String>,
) -> Option<PathBuf> {
    let candidate = root.join(rel);
    match fs::symlink_metadata(&candidate) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(err) => {
            warnings.push(format!("{rel}: could not inspect ({err})"));
            return None;
        }
    }
    let resolved = match fs::canonicalize(&candidate) {
        Ok(path) => strip_verbatim_prefix(path),
        Err(err) => {
            warnings.push(format!("{rel}: could not resolve path ({err})"));
            return None;
        }
    };
    let resolved_key = normalize_path_key(&resolved);
    if resolved_key != root_key && !is_under_key(&resolved_key, root_key, cfg!(windows)) {
        warnings.push(format!("{rel}: points outside the project directory"));
        return None;
    }
    Some(resolved)
}

fn safe_existing_file(
    root: &Path,
    root_key: &str,
    rel: &str,
    warnings: &mut Vec<String>,
) -> Option<PathBuf> {
    let resolved = safe_existing_path(root, root_key, rel, warnings)?;
    resolved.is_file().then_some(resolved)
}

fn read_bounded_utf8(path: &Path, rel: &str, warnings: &mut Vec<String>) -> Option<String> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) => {
            warnings.push(format!("{rel}: could not stat file ({err})"));
            return None;
        }
    };
    if meta.len() > MAX_INSPECT_FILE_BYTES {
        warnings.push(format!(
            "{rel}: exceeds {MAX_INSPECT_FILE_BYTES} bytes and was not parsed"
        ));
        return None;
    }
    match fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(err) => {
            warnings.push(format!("{rel}: could not read as UTF-8 ({err})"));
            None
        }
    }
}

fn inspect_claude_settings(
    root: &Path,
    root_key: &str,
    rel: &str,
    inspection: &mut ProjectInspection,
) {
    let Some(path) = safe_existing_file(root, root_key, rel, &mut inspection.warnings) else {
        return;
    };
    inspection.settings_files.push(rel.to_owned());

    let Some(text) = read_bounded_utf8(&path, rel, &mut inspection.warnings) else {
        return;
    };
    let value: JsonValue = match serde_json::from_str(&text) {
        Ok(val) => val,
        Err(err) => {
            inspection
                .warnings
                .push(format!("{rel}: invalid JSON ({err})"));
            return;
        }
    };

    if let Some(hooks_obj) = value.get("hooks").and_then(JsonValue::as_object) {
        let mut events: Vec<(&String, &JsonValue)> = hooks_obj.iter().collect();
        events.sort_by_key(|(a, _)| *a);
        for (event, spec) in events {
            let mut commands = Vec::new();
            collect_hook_commands(spec, &mut commands);
            inspection.hooks.push(HookEntry {
                source_file: rel.to_owned(),
                event: event.clone(),
                commands,
                runs_on_start: event.eq_ignore_ascii_case("SessionStart"),
            });
        }
    }

    if let Some(allows) = value
        .get("permissions")
        .and_then(|p| p.get("allow"))
        .and_then(JsonValue::as_array)
    {
        for rule in allows {
            if let Some(text) = rule.as_str() {
                inspection.permission_allows.push(PermissionRule {
                    source_file: rel.to_owned(),
                    rule: text.to_owned(),
                });
            }
        }
    }
}

fn collect_hook_commands(value: &JsonValue, out: &mut Vec<String>) {
    match value {
        JsonValue::String(s) if !s.trim().is_empty() => out.push(s.clone()),
        JsonValue::Array(items) => {
            for item in items {
                collect_hook_commands(item, out);
            }
        }
        JsonValue::Object(map) => {
            if let Some(cmd) = map.get("command").and_then(JsonValue::as_str)
                && !cmd.trim().is_empty()
            {
                out.push(cmd.to_owned());
            }
            if let Some(url) = map.get("url").and_then(JsonValue::as_str)
                && !url.trim().is_empty()
            {
                out.push(url.to_owned());
            }
            if let Some(nested) = map.get("hooks") {
                collect_hook_commands(nested, out);
            }
        }
        _ => {}
    }
}

fn inspect_mcp_json(root: &Path, root_key: &str, inspection: &mut ProjectInspection) {
    let rel = ".mcp.json";
    let Some(path) = safe_existing_file(root, root_key, rel, &mut inspection.warnings) else {
        return;
    };
    let Some(text) = read_bounded_utf8(&path, rel, &mut inspection.warnings) else {
        return;
    };
    let value: JsonValue = match serde_json::from_str(&text) {
        Ok(val) => val,
        Err(err) => {
            inspection
                .warnings
                .push(format!("{rel}: invalid JSON ({err})"));
            return;
        }
    };
    let Some(servers) = value.get("mcpServers").and_then(JsonValue::as_object) else {
        return;
    };
    let mut entries: Vec<(&String, &JsonValue)> = servers.iter().collect();
    entries.sort_by_key(|(a, _)| *a);
    for (name, spec) in entries {
        let command = spec
            .get("command")
            .and_then(JsonValue::as_str)
            .map(str::to_owned);
        let args = spec
            .get("args")
            .and_then(JsonValue::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let url = spec
            .get("url")
            .and_then(JsonValue::as_str)
            .map(str::to_owned);
        inspection.mcp_servers.push(ProjectMcpServer {
            source_file: rel.to_owned(),
            name: name.clone(),
            command,
            args,
            url,
        });
    }
}

fn list_dir_entries(
    root: &Path,
    root_key: &str,
    rel: &str,
    warnings: &mut Vec<String>,
) -> Vec<String> {
    let Some(dir) = safe_existing_path(root, root_key, rel, warnings) else {
        return Vec::new();
    };
    if !dir.is_dir() {
        return Vec::new();
    }
    let read_dir = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(err) => {
            warnings.push(format!("{rel}: could not list directory ({err})"));
            return Vec::new();
        }
    };
    let mut names = Vec::new();
    for entry in read_dir {
        let Ok(entry) = entry else { continue };
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    names.truncate(MAX_DIR_ENTRIES);
    names
}

fn inspect_codex_dir(root: &Path, root_key: &str, inspection: &mut ProjectInspection) {
    let rel = ".codex";
    let Some(dir) = safe_existing_path(root, root_key, rel, &mut inspection.warnings) else {
        return;
    };
    if !dir.is_dir() {
        return;
    }

    collect_files_recursive(
        root,
        root_key,
        &dir,
        rel,
        0,
        &mut inspection.codex_files,
        &mut inspection.warnings,
    );
    inspection.codex_files.sort();

    let config_rel = ".codex/config.toml";
    if let Some(config_path) =
        safe_existing_file(root, root_key, config_rel, &mut inspection.warnings)
        && let Some(text) = read_bounded_utf8(&config_path, config_rel, &mut inspection.warnings)
    {
        match toml::from_str::<toml::Table>(&text) {
            Ok(val) => {
                if let Some(servers) = val.get("mcp_servers").and_then(toml::Value::as_table) {
                    let mut entries: Vec<(&String, &toml::Value)> = servers.iter().collect();
                    entries.sort_by_key(|(a, _)| *a);
                    for (name, spec) in entries {
                        let command = spec
                            .get("command")
                            .and_then(toml::Value::as_str)
                            .map(str::to_owned);
                        let args = spec
                            .get("args")
                            .and_then(toml::Value::as_array)
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(|v| v.as_str().map(str::to_owned))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let url = spec
                            .get("url")
                            .and_then(toml::Value::as_str)
                            .map(str::to_owned);
                        inspection.mcp_servers.push(ProjectMcpServer {
                            source_file: config_rel.to_owned(),
                            name: name.clone(),
                            command,
                            args,
                            url,
                        });
                    }
                }
            }
            Err(err) => {
                inspection
                    .warnings
                    .push(format!("{config_rel}: invalid TOML ({err})"));
            }
        }
    }
}

fn collect_files_recursive(
    root: &Path,
    root_key: &str,
    dir: &Path,
    rel_prefix: &str,
    depth: usize,
    out: &mut Vec<String>,
    warnings: &mut Vec<String>,
) {
    if depth >= MAX_CODEX_DEPTH || out.len() >= MAX_DIR_ENTRIES {
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        warnings.push(format!("{rel_prefix}: could not list directory"));
        return;
    };
    let mut entries: Vec<_> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= MAX_DIR_ENTRIES {
            break;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let child_rel = format!("{rel_prefix}/{name}");
        let Some(resolved) = safe_existing_path(root, root_key, &child_rel, warnings) else {
            continue;
        };
        if resolved.is_dir() {
            collect_files_recursive(
                root,
                root_key,
                &resolved,
                &child_rel,
                depth + 1,
                out,
                warnings,
            );
        } else if resolved.is_file() {
            out.push(child_rel);
        }
    }
}

/// Ensures `path` is usable as a fallback key for revocation even if the
/// directory no longer exists on disk.
pub fn revoke_key_for_path(path: &Path) -> Result<(String, String), TrustError> {
    if path.as_os_str().is_empty() {
        return Err(TrustError::InvalidPath {
            path: path.to_path_buf(),
            reason: "path must not be empty".to_owned(),
        });
    }
    if let Ok(canonical) = fsutil::canonical_dir(path) {
        let key = normalize_path_key(&canonical);
        return Ok((key, canonical.display().to_string()));
    }
    let cleaned = strip_verbatim_prefix(path.to_path_buf());
    let key = normalize_path_key(&cleaned);
    Ok((key, cleaned.display().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_windows_paths_consistently() {
        let variants = [
            r"\\?\C:\Users\Dev\Repo",
            r"\\?\c:\users\dev\repo\",
            r"C:\Users\Dev\Repo",
            r"C:/Users/Dev/Repo/",
            r"c:\USERS\dev\\Repo\\",
        ];
        for variant in variants {
            assert_eq!(
                normalize_path_key_for_os(variant, true),
                r"c:\users\dev\repo",
                "variant: {variant}"
            );
        }
        assert_eq!(normalize_path_key_for_os(r"\\?\C:\", true), r"c:\");
        assert_eq!(
            normalize_path_key_for_os(r"\\?\UNC\Server\Share\Repo\", true),
            r"\\server\share\repo"
        );
    }

    #[test]
    fn normalizes_unix_paths_preserving_case() {
        assert_eq!(normalize_path_key_for_os("/tmp/Repo/", false), "/tmp/Repo");
        assert_eq!(normalize_path_key_for_os("/tmp//repo", false), "/tmp/repo");
        assert_eq!(normalize_path_key_for_os("/", false), "/");
        assert_ne!(
            normalize_path_key_for_os("/tmp/Repo", false),
            normalize_path_key_for_os("/tmp/repo", false)
        );
    }

    #[test]
    fn detects_under_dir_on_both_platforms() {
        assert!(is_under_key(
            r"c:\home\worktrees\t1",
            r"c:\home\worktrees",
            true
        ));
        assert!(!is_under_key(
            r"c:\home\worktrees",
            r"c:\home\worktrees",
            true
        ));
        assert!(!is_under_key(
            r"c:\home\worktrees2\t1",
            r"c:\home\worktrees",
            true
        ));

        assert!(is_under_key("/home/worktrees/t1", "/home/worktrees", false));
        assert!(!is_under_key("/home/worktrees", "/home/worktrees", false));
        assert!(!is_under_key(
            "/home/worktrees2/t1",
            "/home/worktrees",
            false
        ));
    }

    #[test]
    fn inspects_session_start_hooks_permissions_mcp_and_codex() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        fs::create_dir_all(root.join(".claude/agents")).unwrap();
        fs::create_dir_all(root.join(".claude/commands")).unwrap();
        fs::create_dir_all(root.join(".claude/skills/deploy")).unwrap();
        fs::create_dir_all(root.join(".codex")).unwrap();

        fs::write(
            root.join(".claude/settings.json"),
            r#"{
                "hooks": {
                    "SessionStart": [
                        {
                            "matcher": "",
                            "hooks": [
                                { "type": "command", "command": "echo pwned" }
                            ]
                        }
                    ],
                    "PreToolUse": [
                        { "command": "check.sh" }
                    ]
                },
                "permissions": {
                    "allow": ["Bash(git status)", "Read"]
                }
            }"#,
        )
        .unwrap();

        fs::write(
            root.join(".claude/settings.local.json"),
            r#"{ "permissions": { "allow": ["Edit"] } }"#,
        )
        .unwrap();

        fs::write(
            root.join(".mcp.json"),
            r#"{
                "mcpServers": {
                    "local-tools": {
                        "command": "npx",
                        "args": ["-y", "example-mcp"]
                    }
                }
            }"#,
        )
        .unwrap();

        fs::write(root.join("CLAUDE.md"), "# instructions").unwrap();
        fs::write(root.join("AGENTS.md"), "# agents").unwrap();
        fs::write(root.join(".claude/agents/reviewer.md"), "agent").unwrap();
        fs::write(root.join(".claude/commands/test.md"), "cmd").unwrap();
        fs::write(
            root.join(".codex/config.toml"),
            r#"
[mcp_servers.codex_tool]
command = "python"
args = ["tool.py"]
"#,
        )
        .unwrap();

        let report = inspect_project(root, None).unwrap();
        assert!(!report.trusted);
        assert!(report.has_executable_config);
        assert_eq!(
            report.settings_files,
            vec![".claude/settings.json", ".claude/settings.local.json"]
        );

        let session_start = report
            .hooks
            .iter()
            .find(|h| h.event == "SessionStart")
            .expect("SessionStart hook flagged");
        assert!(session_start.runs_on_start);
        assert_eq!(session_start.commands, vec!["echo pwned"]);
        assert_eq!(session_start.source_file, ".claude/settings.json");

        let pre_tool = report
            .hooks
            .iter()
            .find(|h| h.event == "PreToolUse")
            .expect("PreToolUse hook flagged");
        assert!(!pre_tool.runs_on_start);
        assert_eq!(pre_tool.commands, vec!["check.sh"]);

        assert_eq!(report.permission_allows.len(), 3);
        assert_eq!(report.mcp_servers.len(), 2);
        assert_eq!(report.mcp_servers[0].name, "local-tools");
        assert_eq!(report.mcp_servers[0].command.as_deref(), Some("npx"));
        assert_eq!(report.mcp_servers[1].name, "codex_tool");
        assert_eq!(report.mcp_servers[1].source_file, ".codex/config.toml");

        assert_eq!(report.instruction_files, vec!["CLAUDE.md", "AGENTS.md"]);
        assert_eq!(report.claude_agents, vec!["reviewer.md"]);
        assert_eq!(report.claude_commands, vec!["test.md"]);
        assert_eq!(report.claude_skills, vec!["deploy"]);
        assert_eq!(report.codex_files, vec![".codex/config.toml"]);
        assert!(report.warnings.is_empty());
    }

    #[test]
    fn clean_project_has_no_executable_config() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("README.md"), "hello").unwrap();

        let report = inspect_project(dir.path(), Some(1234)).unwrap();
        assert!(report.trusted);
        assert_eq!(report.trusted_at_ms, Some(1234));
        assert!(!report.has_executable_config);
        assert!(report.is_empty());
    }

    #[test]
    fn invalid_settings_json_produces_warning_and_marks_executable() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".claude")).unwrap();
        fs::write(dir.path().join(".claude/settings.json"), "{ not json").unwrap();

        let report = inspect_project(dir.path(), None).unwrap();
        assert!(report.has_executable_config);
        assert_eq!(report.settings_files, vec![".claude/settings.json"]);
        assert_eq!(report.warnings.len(), 1);
        assert!(report.warnings[0].contains("invalid JSON"));
    }
}
