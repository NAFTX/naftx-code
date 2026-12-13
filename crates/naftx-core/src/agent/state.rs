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

/// What sort of thing a tool call does, as the agent reports it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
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
    Other,
}

impl ToolKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Delete => "delete",
            Self::Move => "move",
            Self::Search => "search",
            Self::Execute => "execute",
            Self::Think => "think",
            Self::Fetch => "fetch",
            Self::SwitchMode => "switch_mode",
            Self::Other => "other",
        }
    }
}

/// A file a tool call reads or changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolLocation {
    pub path: String,
    pub line: Option<u32>,
}

impl ToolLocation {
    pub fn label(&self) -> String {
        match self.line {
            Some(line) => format!("{}:{line}", self.path),
            None => self.path.clone(),
        }
    }
}

/// What a tool call produced or proposes, possibly shortened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolContent {
    Text(String),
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolActivity {
    pub id: String,
    pub title: String,
    pub status: ToolStatus,
    pub kind: ToolKind,
    pub locations: Vec<ToolLocation>,
    /// The command or arguments, summarized.
    pub input: Option<String>,
    pub content: Vec<ToolContent>,
}

impl ToolActivity {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            status: ToolStatus::Pending,
            kind: ToolKind::Other,
            locations: Vec::new(),
            input: None,
            content: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanPriority {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

impl PlanStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
        }
    }
}

/// One step of the agent's plan for the turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanEntry {
    pub content: String,
    pub priority: PlanPriority,
    pub status: PlanStatus,
}

/// What a mode means, for agents whose modes NAFTX recognizes. The first three
/// are permission levels; `Plan` is a way of working in which the agent plans
/// and does not change anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModePreset {
    /// Uses the agent?s supervised policy. Codex may allow safe operations.
    Supervised,
    AutoAcceptEdits,
    /// Acts without asking.
    FullAccess,
    Plan,
}

impl ModePreset {
    /// Recognizes stored mode ids: Claude's `default`,
    /// `acceptEdits`, `bypassPermissions` and `plan`, and Codex's
    /// `read-only`, `auto` and `full-access`.
    pub fn of(mode_id: &str) -> Option<Self> {
        Some(match mode_id {
            "default" | "read-only" => Self::Supervised,
            "acceptEdits" | "auto" => Self::AutoAcceptEdits,
            "bypassPermissions" | "full-access" => Self::FullAccess,
            "plan" => Self::Plan,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentMode {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub preset: Option<ModePreset>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionCategory {
    Model,
    ModelConfig,
    ThoughtLevel,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionValue {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// The heading the agent lists it under, if any.
    pub group: Option<String>,
}

/// A choice the agent offers for the session, such as its model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentOption {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub category: OptionCategory,
    pub value: String,
    pub values: Vec<OptionValue>,
}

/// The agent's modes and options, and which are in effect.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentSettings {
    pub modes: Vec<AgentMode>,
    pub mode: Option<String>,
    pub options: Vec<AgentOption>,
}

impl AgentSettings {
    /// The current value of the model option, if the agent has one.
    pub fn model(&self) -> Option<&str> {
        let option = self
            .options
            .iter()
            .find(|option| option.category == OptionCategory::Model)?;
        Some(&option.value)
    }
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
    /// The agent's reasoning during the current turn, where it shares it.
    pub thought: String,
    /// The agent's plan for the current turn.
    pub plan: Vec<PlanEntry>,
    pub settings: AgentSettings,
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
    /// Reasoning to append to the turn's thought.
    Thought(String),
    /// The plan, replacing the previous one.
    Plan(Vec<PlanEntry>),
    /// The modes or options changed.
    Settings(AgentSettings),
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
                self.thought.clear();
                self.plan.clear();
            }
            AgentChange::Thought(text) => self.thought.push_str(text),
            AgentChange::Plan(entries) => self.plan.clone_from(entries),
            AgentChange::Settings(settings) => self.settings.clone_from(settings),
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
