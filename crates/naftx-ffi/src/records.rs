use naftx_protocol as wire;
use naftx_protocol::client::ClientError;

#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum FfiError {
    /// The URL is malformed, or is cleartext HTTP to a remote host.
    #[error("{0}")]
    InvalidAddress(String),
    #[error("{0}")]
    Unauthorized(String),
    #[error("{0}")]
    ProjectUntrusted(String),
    #[error("{0}")]
    Request(String),
    #[error("{0}")]
    Connection(String),
}

impl From<ClientError> for FfiError {
    fn from(err: ClientError) -> Self {
        let message = err.to_string();
        match err {
            ClientError::InvalidUrl(_) | ClientError::InsecureUrl(_) => {
                Self::InvalidAddress(message)
            }
            ClientError::Api { status: 401, .. } => Self::Unauthorized(message),
            ClientError::Api { ref code, .. } if code == wire::CODE_PROJECT_UNTRUSTED => {
                Self::ProjectUntrusted(message)
            }
            ClientError::Api { .. } | ClientError::InvalidId => Self::Request(message),
            ClientError::Transport(_) | ClientError::Protocol(_) | ClientError::Unavailable(_) => {
                Self::Connection(message)
            }
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct DaemonHealth {
    pub version: String,
    pub protocol_version: u32,
}

impl From<wire::Health> for DaemonHealth {
    fn from(health: wire::Health) -> Self {
        Self {
            version: health.version,
            protocol_version: health.protocol_version,
        }
    }
}

/// Named to avoid colliding with the platform `Thread` types.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ThreadSummary {
    pub id: String,
    pub title: String,
    pub project_path: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// The agent last started for the thread.
    pub agent: Option<SupportedAgent>,
    /// What the thread's agent may do without asking.
    pub permission_mode: PermissionLevel,
    /// The agent plans and does not change anything.
    pub plan: bool,
}

impl From<wire::Thread> for ThreadSummary {
    fn from(thread: wire::Thread) -> Self {
        Self {
            id: thread.id,
            title: thread.title,
            project_path: thread.project_path,
            created_at_ms: thread.created_at_ms,
            updated_at_ms: thread.updated_at_ms,
            agent: thread.provider.map(Into::into),
            permission_mode: thread.permission_mode.into(),
            plan: thread.plan,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ThreadRemoval {
    pub thread_id: String,
    /// Path retained by older daemons or when cleanup could not be scheduled.
    pub worktree_retained: Option<String>,
    /// The agent could not be made to erase its own transcript of the thread.
    pub agent_history_retained: bool,
}

impl From<wire::ThreadDeletion> for ThreadRemoval {
    fn from(deletion: wire::ThreadDeletion) -> Self {
        Self {
            thread_id: deletion.thread_id,
            worktree_retained: deletion.worktree_retained,
            agent_history_retained: deletion.agent_history_retained,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MessageRole {
    User,
    Agent,
    System,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ChatMessage {
    pub id: String,
    pub thread_id: String,
    pub role: MessageRole,
    pub body: String,
    pub created_at_ms: i64,
    /// The agent that wrote it, for messages from an agent session.
    pub agent: Option<SupportedAgent>,
    /// The model behind an agent's reply, where the agent names it.
    pub model: Option<String>,
}

impl From<wire::Message> for ChatMessage {
    fn from(message: wire::Message) -> Self {
        Self {
            id: message.id,
            thread_id: message.thread_id,
            role: match message.role {
                wire::Role::User => MessageRole::User,
                wire::Role::Agent => MessageRole::Agent,
                wire::Role::System => MessageRole::System,
            },
            body: message.body,
            created_at_ms: message.created_at_ms,
            agent: message.provider.map(Into::into),
            model: message.model,
        }
    }
}

/// Remote devices can start only the built-in agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SupportedAgent {
    Claude,
    Codex,
}

impl From<wire::Provider> for SupportedAgent {
    fn from(provider: wire::Provider) -> Self {
        match provider {
            wire::Provider::Claude => Self::Claude,
            wire::Provider::Codex => Self::Codex,
        }
    }
}

impl From<SupportedAgent> for wire::AgentKind {
    fn from(agent: SupportedAgent) -> Self {
        match agent {
            SupportedAgent::Claude => Self::Claude,
            SupportedAgent::Codex => Self::Codex,
        }
    }
}

/// How a session is driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SessionKind {
    /// Typed input and raw output.
    Terminal,
    /// Prompts, replies and approvals.
    Agent,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct RunningSession {
    pub id: String,
    pub thread_id: String,
    pub program: String,
    pub kind: SessionKind,
}

impl From<wire::Session> for RunningSession {
    fn from(session: wire::Session) -> Self {
        Self {
            id: session.id,
            thread_id: session.thread_id,
            program: session.program,
            kind: match session.interface {
                wire::SessionInterface::Terminal => SessionKind::Terminal,
                wire::SessionInterface::Agent => SessionKind::Agent,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ToolCallState {
    Pending,
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ToolCallKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    SwitchMode,
    Other,
}

impl From<wire::ToolKind> for ToolCallKind {
    fn from(kind: wire::ToolKind) -> Self {
        match kind {
            wire::ToolKind::Read => Self::Read,
            wire::ToolKind::Edit => Self::Edit,
            wire::ToolKind::Delete => Self::Delete,
            wire::ToolKind::Move => Self::Move,
            wire::ToolKind::Search => Self::Search,
            wire::ToolKind::Execute => Self::Execute,
            wire::ToolKind::Think => Self::Think,
            wire::ToolKind::Fetch => Self::Fetch,
            wire::ToolKind::SwitchMode => Self::SwitchMode,
            wire::ToolKind::Other => Self::Other,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FileLocation {
    pub path: String,
    pub line: Option<u32>,
}

/// What a tool call produced or proposes.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum ToolOutput {
    Text {
        text: String,
    },
    /// `old_text` is `None` for a new file.
    Diff {
        path: String,
        old_text: Option<String>,
        new_text: String,
    },
    Terminal {
        terminal_id: String,
    },
}

impl From<wire::ToolContent> for ToolOutput {
    fn from(content: wire::ToolContent) -> Self {
        match content {
            wire::ToolContent::Text { text } => Self::Text { text },
            wire::ToolContent::Diff {
                path,
                old_text,
                new_text,
            } => Self::Diff {
                path,
                old_text,
                new_text,
            },
            wire::ToolContent::Terminal { terminal_id } => Self::Terminal { terminal_id },
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ToolCallSummary {
    pub id: String,
    pub title: String,
    pub state: ToolCallState,
    pub kind: ToolCallKind,
    pub locations: Vec<FileLocation>,
    /// The command or arguments, summarized.
    pub input: Option<String>,
    pub output: Vec<ToolOutput>,
}

impl From<wire::ToolActivity> for ToolCallSummary {
    fn from(tool: wire::ToolActivity) -> Self {
        Self {
            id: tool.id,
            title: tool.title,
            state: match tool.status {
                wire::ToolStatus::Pending => ToolCallState::Pending,
                wire::ToolStatus::Running => ToolCallState::Running,
                wire::ToolStatus::Completed => ToolCallState::Completed,
                wire::ToolStatus::Failed => ToolCallState::Failed,
            },
            kind: tool.kind.into(),
            locations: tool
                .locations
                .into_iter()
                .map(|location| FileLocation {
                    path: location.path,
                    line: location.line,
                })
                .collect(),
            input: tool.input,
            output: tool.content.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PlanStepPriority {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PlanStepState {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PlanStep {
    pub content: String,
    pub priority: PlanStepPriority,
    pub state: PlanStepState,
}

impl From<wire::PlanEntry> for PlanStep {
    fn from(entry: wire::PlanEntry) -> Self {
        Self {
            content: entry.content,
            priority: match entry.priority {
                wire::PlanPriority::High => PlanStepPriority::High,
                wire::PlanPriority::Medium => PlanStepPriority::Medium,
                wire::PlanPriority::Low => PlanStepPriority::Low,
            },
            state: match entry.status {
                wire::PlanStatus::Pending => PlanStepState::Pending,
                wire::PlanStatus::InProgress => PlanStepState::InProgress,
                wire::PlanStatus::Completed => PlanStepState::Completed,
            },
        }
    }
}

/// Supervised, Auto-accept edits and Full access are permission levels; Plan
/// is a way of working.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ModeKind {
    Supervised,
    AutoAcceptEdits,
    FullAccess,
    Plan,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AgentModeChoice {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub kind: Option<ModeKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AgentOptionKind {
    Model,
    ModelConfig,
    ThoughtLevel,
    Other,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AgentOptionValue {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub group: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AgentOptionChoice {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub kind: AgentOptionKind,
    pub value: String,
    pub values: Vec<AgentOptionValue>,
}

/// An agent session's modes and options, and which are in effect.
#[derive(Debug, Clone, uniffi::Record)]
pub struct AgentControls {
    pub modes: Vec<AgentModeChoice>,
    pub mode: Option<String>,
    pub options: Vec<AgentOptionChoice>,
}

impl From<wire::AgentSettings> for AgentControls {
    fn from(settings: wire::AgentSettings) -> Self {
        Self {
            modes: settings
                .modes
                .into_iter()
                .map(|mode| AgentModeChoice {
                    id: mode.id,
                    name: mode.name,
                    description: mode.description,
                    kind: mode.preset.map(|preset| match preset {
                        wire::ModePreset::Supervised => ModeKind::Supervised,
                        wire::ModePreset::AutoAcceptEdits => ModeKind::AutoAcceptEdits,
                        wire::ModePreset::FullAccess => ModeKind::FullAccess,
                        wire::ModePreset::Plan => ModeKind::Plan,
                    }),
                })
                .collect(),
            mode: settings.mode,
            options: settings
                .options
                .into_iter()
                .map(|option| AgentOptionChoice {
                    id: option.id,
                    name: option.name,
                    description: option.description,
                    kind: match option.category {
                        wire::OptionCategory::Model => AgentOptionKind::Model,
                        wire::OptionCategory::ModelConfig => AgentOptionKind::ModelConfig,
                        wire::OptionCategory::ThoughtLevel => AgentOptionKind::ThoughtLevel,
                        wire::OptionCategory::Other => AgentOptionKind::Other,
                    },
                    value: option.value,
                    values: option
                        .values
                        .into_iter()
                        .map(|value| AgentOptionValue {
                            id: value.id,
                            name: value.name,
                            description: value.description,
                            group: value.group,
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ApprovalKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ApprovalChoice {
    pub id: String,
    pub name: String,
    pub kind: ApprovalKind,
}

impl From<wire::PermissionChoice> for ApprovalChoice {
    fn from(choice: wire::PermissionChoice) -> Self {
        Self {
            id: choice.id,
            name: choice.name,
            kind: match choice.kind {
                wire::ChoiceKind::AllowOnce => ApprovalKind::AllowOnce,
                wire::ChoiceKind::AllowAlways => ApprovalKind::AllowAlways,
                wire::ChoiceKind::RejectOnce => ApprovalKind::RejectOnce,
                wire::ChoiceKind::RejectAlways => ApprovalKind::RejectAlways,
            },
        }
    }
}

/// An action the agent will not take until a person answers.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ApprovalRequest {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub choices: Vec<ApprovalChoice>,
}

impl From<wire::PermissionRequest> for ApprovalRequest {
    fn from(request: wire::PermissionRequest) -> Self {
        Self {
            id: request.id,
            title: request.title,
            detail: request.detail,
            choices: request.choices.into_iter().map(Into::into).collect(),
        }
    }
}

/// The turn an agent has in progress. Finished text arrives as messages.
#[derive(Debug, Clone, uniffi::Record)]
pub struct AgentSnapshot {
    pub session_id: String,
    pub thread_id: String,
    /// Rises with every change.
    pub seq: u64,
    pub busy: bool,
    pub text: String,
    pub tool_calls: Vec<ToolCallSummary>,
    pub approvals: Vec<ApprovalRequest>,
    pub thought: String,
    pub plan: Vec<PlanStep>,
    pub controls: AgentControls,
}

impl From<wire::AgentState> for AgentSnapshot {
    fn from(state: wire::AgentState) -> Self {
        Self {
            session_id: state.session_id,
            thread_id: state.thread_id,
            seq: state.seq,
            busy: state.busy,
            text: state.text,
            tool_calls: state.tools.into_iter().map(Into::into).collect(),
            approvals: state.permissions.into_iter().map(Into::into).collect(),
            thought: state.thought,
            plan: state.plan.into_iter().map(Into::into).collect(),
            controls: state.settings.into(),
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct TrustedProject {
    pub project_path: String,
    pub trusted_at_ms: i64,
}

impl From<wire::TrustedProject> for TrustedProject {
    fn from(project: wire::TrustedProject) -> Self {
        Self {
            project_path: project.project_path,
            trusted_at_ms: project.trusted_at_ms,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct HookEntry {
    pub source_file: String,
    pub event: String,
    pub commands: Vec<String>,
    pub runs_on_start: bool,
}

impl From<wire::HookEntry> for HookEntry {
    fn from(hook: wire::HookEntry) -> Self {
        Self {
            source_file: hook.source_file,
            event: hook.event,
            commands: hook.commands,
            runs_on_start: hook.runs_on_start,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ProjectMcpServer {
    pub source_file: String,
    pub name: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
}

impl From<wire::ProjectMcpServer> for ProjectMcpServer {
    fn from(server: wire::ProjectMcpServer) -> Self {
        Self {
            source_file: server.source_file,
            name: server.name,
            command: server.command,
            args: server.args,
            url: server.url,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PermissionRule {
    pub source_file: String,
    pub rule: String,
}

impl From<wire::PermissionRule> for PermissionRule {
    fn from(rule: wire::PermissionRule) -> Self {
        Self {
            source_file: rule.source_file,
            rule: rule.rule,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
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

impl From<wire::ProjectInspection> for ProjectInspection {
    fn from(report: wire::ProjectInspection) -> Self {
        Self {
            project_path: report.project_path,
            trusted: report.trusted,
            trusted_at_ms: report.trusted_at_ms,
            has_executable_config: report.has_executable_config,
            settings_files: report.settings_files,
            hooks: report.hooks.into_iter().map(Into::into).collect(),
            permission_allows: report
                .permission_allows
                .into_iter()
                .map(Into::into)
                .collect(),
            mcp_servers: report.mcp_servers.into_iter().map(Into::into).collect(),
            instruction_files: report.instruction_files,
            claude_agents: report.claude_agents,
            claude_commands: report.claude_commands,
            claude_skills: report.claude_skills,
            codex_files: report.codex_files,
            warnings: report.warnings,
        }
    }
}

/// What an agent may do without asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PermissionLevel {
    Supervised,
    AutoAcceptEdits,
    FullAccess,
}

impl From<wire::PermissionMode> for PermissionLevel {
    fn from(mode: wire::PermissionMode) -> Self {
        match mode {
            wire::PermissionMode::Supervised => Self::Supervised,
            wire::PermissionMode::AutoAcceptEdits => Self::AutoAcceptEdits,
            wire::PermissionMode::FullAccess => Self::FullAccess,
        }
    }
}

impl From<PermissionLevel> for wire::PermissionMode {
    fn from(mode: PermissionLevel) -> Self {
        match mode {
            PermissionLevel::Supervised => Self::Supervised,
            PermissionLevel::AutoAcceptEdits => Self::AutoAcceptEdits,
            PermissionLevel::FullAccess => Self::FullAccess,
        }
    }
}

/// What a project's new threads start in.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ProjectPermission {
    pub project_path: String,
    /// The project's own choice, if it has one.
    pub permission_mode: Option<PermissionLevel>,
    /// The project's choice, or else the global default.
    pub effective: PermissionLevel,
}

impl From<wire::ProjectPermissionMode> for ProjectPermission {
    fn from(found: wire::ProjectPermissionMode) -> Self {
        Self {
            project_path: found.project_path,
            permission_mode: found.permission_mode.map(Into::into),
            effective: found.effective.into(),
        }
    }
}
