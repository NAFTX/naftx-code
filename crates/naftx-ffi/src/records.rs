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
}

impl From<wire::ThreadDeletion> for ThreadRemoval {
    fn from(deletion: wire::ThreadDeletion) -> Self {
        Self {
            thread_id: deletion.thread_id,
            worktree_retained: deletion.worktree_retained,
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

#[derive(Debug, Clone, uniffi::Record)]
pub struct RunningSession {
    pub id: String,
    pub thread_id: String,
    pub program: String,
}

impl From<wire::Session> for RunningSession {
    fn from(session: wire::Session) -> Self {
        Self {
            id: session.id,
            thread_id: session.thread_id,
            program: session.program,
        }
    }
}
