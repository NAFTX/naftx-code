//! The permission mode of a thread and the defaults new threads take.

use serde::{Deserialize, Serialize};

/// What an agent may do without asking. Planning is separate: it is switched
/// on and off on top of the chosen mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Asks before editing files or running commands.
    #[default]
    Supervised,
    AutoAcceptEdits,
    /// Acts without asking.
    FullAccess,
}

/// `PUT /api/threads/{thread}/mode`, from any client. A field left out is not
/// changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateThreadMode {
    #[serde(default)]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default)]
    pub plan: Option<bool>,
}

/// `PUT /api/settings/permission-mode`: the global default for new threads.
/// Local clients only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateDefaultPermissionMode {
    pub permission_mode: PermissionMode,
}

/// What a project's new threads start in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectPermissionMode {
    /// The canonical project root the override is kept for.
    pub project_path: String,
    /// The project's own choice, if it has one.
    pub permission_mode: Option<PermissionMode>,
    /// The project's choice, or else the global default.
    pub effective: PermissionMode,
}

/// `PUT /api/projects/mode`: sets a project's default, or with no mode removes
/// it. Local clients only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateProjectPermissionMode {
    pub path: String,
    #[serde(default)]
    pub permission_mode: Option<PermissionMode>,
}
