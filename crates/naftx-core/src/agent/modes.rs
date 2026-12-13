//! The permission mode a person chooses for a thread.
//!
//! Three levels, whatever the agent calls them. Planning is not one of them:
//! it is switched on and off on top of the chosen level.

use serde::{Deserialize, Serialize};

use super::{AgentKind, ModePreset};

/// The id both agents give their planning mode.
pub(crate) const PLAN_MODE: &str = "plan";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    /// Asks before editing files or running commands.
    #[default]
    Supervised,
    AutoAcceptEdits,
    /// Acts without asking.
    FullAccess,
}

impl PermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Supervised => "supervised",
            Self::AutoAcceptEdits => "auto-accept-edits",
            Self::FullAccess => "full-access",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Self::Supervised, Self::AutoAcceptEdits, Self::FullAccess]
            .into_iter()
            .find(|mode| mode.as_str() == value)
    }

    /// `None` for planning, which is not a permission level.
    pub fn from_preset(preset: ModePreset) -> Option<Self> {
        match preset {
            ModePreset::Supervised => Some(Self::Supervised),
            ModePreset::AutoAcceptEdits => Some(Self::AutoAcceptEdits),
            ModePreset::FullAccess => Some(Self::FullAccess),
            ModePreset::Plan => None,
        }
    }

    /// The agent's own id for this level.
    pub(crate) fn mode_id(self, agent: AgentKind) -> &'static str {
        match (agent, self) {
            (AgentKind::Claude, Self::Supervised) => "default",
            (AgentKind::Claude, Self::AutoAcceptEdits) => "acceptEdits",
            (AgentKind::Claude, Self::FullAccess) => "bypassPermissions",
            (AgentKind::Codex, Self::Supervised) => "read-only",
            (AgentKind::Codex, Self::AutoAcceptEdits) => "auto",
            (AgentKind::Codex, Self::FullAccess) => "full-access",
        }
    }
}

/// How much a mode lets the agent do unasked. A mode NAFTX does not know
/// counts as the most.
pub(super) fn reach(mode_id: &str) -> u8 {
    match ModePreset::of(mode_id) {
        Some(ModePreset::Supervised | ModePreset::Plan) => 0,
        Some(ModePreset::AutoAcceptEdits) => 1,
        Some(ModePreset::FullAccess) | None => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_level_has_a_known_id_per_agent() {
        for agent in [AgentKind::Claude, AgentKind::Codex] {
            for mode in [
                PermissionMode::Supervised,
                PermissionMode::AutoAcceptEdits,
                PermissionMode::FullAccess,
            ] {
                let preset = ModePreset::of(mode.mode_id(agent)).unwrap();
                assert_eq!(PermissionMode::from_preset(preset), Some(mode));
                assert_eq!(PermissionMode::parse(mode.as_str()), Some(mode));
            }
        }
    }
}
