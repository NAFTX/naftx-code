//! What an agent session is doing, and how that changes.
//!
//! Finished text arrives as ordinary [`Message`](super::Message)s. This covers
//! only the turn in progress.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Pending,
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolActivity {
    pub id: String,
    pub title: String,
    pub status: ToolStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

impl ChoiceKind {
    pub fn allows(self) -> bool {
        matches!(self, Self::AllowOnce | Self::AllowAlways)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionChoice {
    pub id: String,
    /// The agent's own label for the choice.
    pub name: String,
    pub kind: ChoiceKind,
}

/// An action the agent will not take until a person answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRequest {
    pub id: String,
    pub title: String,
    /// The command or change in question, possibly shortened.
    pub detail: String,
    pub choices: Vec<PermissionChoice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcome {
    Completed,
    Cancelled,
    LimitReached,
    Refused,
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentState {
    pub session_id: String,
    pub thread_id: String,
    /// Rises by one with every change, so that clients can spot a gap.
    pub seq: u64,
    pub busy: bool,
    /// Reply text not yet saved as a message.
    pub text: String,
    /// Tool calls of the current turn, oldest first.
    pub tools: Vec<ToolActivity>,
    pub permissions: Vec<PermissionRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentChange {
    TurnStarted,
    /// Text to append to the reply.
    Text {
        text: String,
    },
    /// The reply text so far has been saved as a message.
    TextCommitted,
    /// A tool call appeared or changed.
    Tool {
        tool: ToolActivity,
    },
    PermissionRequested {
        request: PermissionRequest,
    },
    PermissionResolved {
        request_id: String,
    },
    TurnEnded {
        outcome: TurnOutcome,
        detail: Option<String>,
    },
}

impl AgentState {
    /// Applies change number `seq`. Returns `false` if changes before it are
    /// missing, in which case the state must be fetched again.
    pub fn apply(&mut self, seq: u64, change: AgentChange) -> bool {
        if seq <= self.seq {
            return true;
        }
        if seq != self.seq + 1 {
            return false;
        }
        self.seq = seq;
        match change {
            AgentChange::TurnStarted => {
                self.busy = true;
                self.text.clear();
                self.tools.clear();
            }
            AgentChange::Text { text } => self.text.push_str(&text),
            AgentChange::TextCommitted => self.text.clear(),
            AgentChange::Tool { tool } => match self.tools.iter_mut().find(|t| t.id == tool.id) {
                Some(existing) => *existing = tool,
                None => self.tools.push(tool),
            },
            AgentChange::PermissionRequested { request } => self.permissions.push(request),
            AgentChange::PermissionResolved { request_id } => {
                self.permissions.retain(|request| request.id != request_id);
            }
            AgentChange::TurnEnded { .. } => self.busy = false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> AgentChange {
        AgentChange::Text { text: value.into() }
    }

    #[test]
    fn applies_changes_in_order_and_reports_gaps() {
        let mut state = AgentState::default();
        assert!(state.apply(1, AgentChange::TurnStarted));
        assert!(state.apply(2, text("a")));
        // A repeat, as when a snapshot already covers it, changes nothing.
        assert!(state.apply(2, text("a")));
        assert_eq!(state.text, "a");

        assert!(!state.apply(4, text("c")));
        assert_eq!((state.seq, state.text.as_str()), (2, "a"));
    }

    #[test]
    fn has_a_stable_json_shape() {
        let change = AgentChange::PermissionResolved {
            request_id: "r".into(),
        };
        assert_eq!(
            serde_json::to_string(&change).unwrap(),
            r#"{"kind":"permission_resolved","request_id":"r"}"#
        );
    }
}
