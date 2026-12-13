//! Wire types for project trust and project-local agent configuration inspection.

use serde::{Deserialize, Serialize};

pub const CODE_PROJECT_UNTRUSTED: &str = "project_untrusted";

/// A project the user has explicitly trusted on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedProject {
    pub project_path: String,
    pub trusted_at_ms: i64,
}

/// Request body for `PUT /api/projects/trust` and `DELETE /api/projects/trust`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustProjectRequest {
    pub path: String,
}

/// A hook declared in project settings that can run commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookEntry {
    pub source_file: String,
    pub event: String,
    pub commands: Vec<String>,
    /// True for hooks that execute automatically when an agent starts (e.g. `SessionStart`).
    pub runs_on_start: bool,
}

/// An MCP server declared inside the project (`.mcp.json` or `.codex/config.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMcpServer {
    pub source_file: String,
    pub name: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
}

/// A `permissions.allow` rule declared in project settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRule {
    pub source_file: String,
    pub rule: String,
}

/// What an agent would load from a project directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// Structured payload attached to a `project_untrusted` API error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectUntrustedError {
    pub project_path: String,
    pub inspection: ProjectInspection,
}

#[cfg(test)]
mod tests {
    use crate::{ApiError, ServerEvent};

    #[test]
    fn trust_types_have_a_stable_json_shape() {
        let err = ApiError::new("not_found", "missing");
        assert_eq!(
            serde_json::to_string(&err).unwrap(),
            r#"{"code":"not_found","message":"missing"}"#
        );

        let event = ServerEvent::ProjectTrustChanged {
            project_path: "/repo".into(),
            trusted: true,
            trusted_at_ms: Some(42),
        };
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"project_trust_changed","project_path":"/repo","trusted":true,"trusted_at_ms":42}"#
        );
    }
}
