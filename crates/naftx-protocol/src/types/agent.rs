//! What an agent session is doing, and how that changes.
//!
//! Finished text arrives as ordinary [`Message`](super::Message)s. This covers
//! only the turn in progress.

use serde::{Deserialize, Serialize};

use super::AgentSettings;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Pending,
    Running,
    Completed,
    Failed,
}

/// What sort of thing a tool call does, as the agent reports it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    SwitchMode,
    #[default]
    #[serde(other)]
    Other,
}

/// A file a tool call reads or changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolLocation {
    pub path: String,
    pub line: Option<u32>,
}

/// What a tool call produced or proposes. Long text is shortened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolContent {
    Text {
        text: String,
    },
    /// A file change. `old_text` is `None` for a new file.
    Diff {
        path: String,
        old_text: Option<String>,
        new_text: String,
    },
    /// Output of a terminal the agent runs itself.
    Terminal {
        terminal_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolActivity {
    pub id: String,
    pub title: String,
    pub status: ToolStatus,
    #[serde(default)]
    pub kind: ToolKind,
    #[serde(default)]
    pub locations: Vec<ToolLocation>,
    /// The command or arguments, summarized.
    #[serde(default)]
    pub input: Option<String>,
    #[serde(default)]
    pub content: Vec<ToolContent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanPriority {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

/// One step of the agent's plan for the turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanEntry {
    pub content: String,
    pub priority: PlanPriority,
    pub status: PlanStatus,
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
    /// The agent's reasoning during the turn, where it shares it.
    #[serde(default)]
    pub thought: String,
    /// The agent's plan for the turn.
    #[serde(default)]
    pub plan: Vec<PlanEntry>,
    #[serde(default)]
    pub settings: AgentSettings,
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
    /// Reasoning to append to [`AgentState::thought`].
    Thought {
        text: String,
    },
    /// The plan, replacing the previous one.
    Plan {
        entries: Vec<PlanEntry>,
    },
    /// The session's modes or options changed.
    Settings {
        settings: AgentSettings,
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
                self.thought.clear();
                self.plan.clear();
            }
            AgentChange::Thought { text } => self.thought.push_str(&text),
            AgentChange::Plan { entries } => self.plan = entries,
            AgentChange::Settings { settings } => self.settings = settings,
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

        let tool = ToolActivity {
            id: "t".into(),
            title: "Edit a.rs".into(),
            status: ToolStatus::Running,
            kind: ToolKind::Edit,
            locations: vec![ToolLocation {
                path: "a.rs".into(),
                line: Some(3),
            }],
            input: None,
            content: vec![ToolContent::Diff {
                path: "a.rs".into(),
                old_text: None,
                new_text: "x".into(),
            }],
        };
        assert_eq!(
            serde_json::to_value(AgentChange::Tool { tool }).unwrap(),
            serde_json::json!({
                "kind": "tool",
                "tool": {
                    "id": "t", "title": "Edit a.rs", "status": "running", "kind": "edit",
                    "locations": [{"path": "a.rs", "line": 3}],
                    "input": null,
                    "content": [{"type": "diff", "path": "a.rs", "old_text": null,
                                 "new_text": "x"}],
                },
            })
        );
        let plan = AgentChange::Plan {
            entries: vec![PlanEntry {
                content: "Read".into(),
                priority: PlanPriority::High,
                status: PlanStatus::InProgress,
            }],
        };
        assert_eq!(
            serde_json::to_string(&plan).unwrap(),
            r#"{"kind":"plan","entries":[{"content":"Read","priority":"high","status":"in_progress"}]}"#
        );
        assert_eq!(
            serde_json::to_string(&AgentChange::Thought { text: "hm".into() }).unwrap(),
            r#"{"kind":"thought","text":"hm"}"#
        );
    }

    #[test]
    fn older_tool_shapes_still_parse() {
        let tool: ToolActivity =
            serde_json::from_str(r#"{"id":"t","title":"x","status":"pending","kind":"new_kind"}"#)
                .unwrap();
        assert_eq!(tool.kind, ToolKind::Other);
        assert!(tool.content.is_empty());
    }
}
