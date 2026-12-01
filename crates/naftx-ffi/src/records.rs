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
}

impl From<wire::Thread> for ThreadSummary {
    fn from(thread: wire::Thread) -> Self {
        Self {
            id: thread.id,
            title: thread.title,
            project_path: thread.project_path,
            created_at_ms: thread.created_at_ms,
            updated_at_ms: thread.updated_at_ms,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ThreadRemoval {
    pub thread_id: String,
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
        }
    }
}

/// Remote devices can start only the built-in agents.
#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum SupportedAgent {
    Claude,
    Codex,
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

#[derive(Debug, Clone, uniffi::Record)]
pub struct ToolCallSummary {
    pub id: String,
    pub title: String,
    pub state: ToolCallState,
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
        }
    }
}
