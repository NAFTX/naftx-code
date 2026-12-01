//! What a running agent is doing right now.
//!
//! Finished text becomes ordinary thread messages. Only the turn in progress
//! lives here, so that a client connecting late can still see it and answer any
//! pending approval.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Pending,
    Running,
    Completed,
    Failed,
}

impl ToolStatus {
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Completed | Self::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolActivity {
    pub id: String,
    pub title: String,
    pub status: ToolStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionChoice {
    pub id: String,
    /// The agent's own label for the choice.
    pub name: String,
    pub kind: ChoiceKind,
}

/// An action the agent will not take until a person answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionPrompt {
    pub id: String,
    pub title: String,
    /// The command or change in question, possibly shortened.
    pub detail: String,
    pub choices: Vec<PermissionChoice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnOutcome {
    Completed,
    Cancelled,
    LimitReached,
    Refused,
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
    pub permissions: Vec<PermissionPrompt>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentChange {
    TurnStarted,
    /// Text to append to the reply.
    Text(String),
    /// The reply text so far has been saved as a message.
    TextCommitted,
    /// A tool call appeared or changed.
    Tool(ToolActivity),
    PermissionRequested(PermissionPrompt),
    PermissionResolved {
        request_id: String,
    },
    TurnEnded {
        outcome: TurnOutcome,
        detail: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentUpdate {
    pub session_id: String,
    pub thread_id: String,
    pub seq: u64,
    pub change: AgentChange,
}

impl AgentState {
    pub(super) fn apply(&mut self, change: &AgentChange) {
        match change {
            AgentChange::TurnStarted => {
                self.busy = true;
                self.text.clear();
                self.tools.clear();
            }
            AgentChange::Text(text) => self.text.push_str(text),
            AgentChange::TextCommitted => self.text.clear(),
            AgentChange::Tool(tool) => match self.tools.iter_mut().find(|t| t.id == tool.id) {
                Some(existing) => existing.clone_from(tool),
                None => self.tools.push(tool.clone()),
            },
            AgentChange::PermissionRequested(prompt) => self.permissions.push(prompt.clone()),
            AgentChange::PermissionResolved { request_id } => {
                self.permissions.retain(|prompt| &prompt.id != request_id);
            }
            AgentChange::TurnEnded { .. } => self.busy = false,
        }
    }
}
