//! Wire types: plain owned structs and enums, safe to mirror across FFI.

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 3;
pub const DEFAULT_PORT: u16 = 4747;
pub const SERVICE_NAME: &str = "naftxd";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub service: String,
    pub version: String,
    pub protocol_version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub telemetry_enabled: bool,
    pub privacy_prompt_answered: bool,
    pub theme: String,
    /// The permission mode new threads start in, unless their project has its
    /// own.
    #[serde(default)]
    pub default_permission_mode: PermissionMode,
    /// The daemon's environment has `DO_NOT_TRACK=1`, which overrides opt-in.
    pub do_not_track: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateTelemetry {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub title: String,
    pub project_path: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// The agent last started for the thread.
    #[serde(default)]
    pub provider: Option<Provider>,
    /// What the thread's agent may do without asking.
    #[serde(default)]
    pub permission_mode: PermissionMode,
    /// The agent plans and does not change anything.
    #[serde(default)]
    pub plan: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateThread {
    /// Empty means "name it after the project directory".
    pub title: String,
    /// A directory on the daemon's machine.
    pub project_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadDeletion {
    pub thread_id: String,
    /// Path retained by older daemons or when cleanup could not be scheduled.
    pub worktree_retained: Option<String>,
    /// The agent could not be made to erase its own transcript of the thread.
    pub agent_history_retained: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Agent,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub thread_id: String,
    pub role: Role,
    pub body: String,
    pub created_at_ms: i64,
    /// The agent that wrote it, for messages from an agent session.
    #[serde(default)]
    pub provider: Option<Provider>,
    /// The model behind an agent's reply, where the agent names it.
    #[serde(default)]
    pub model: Option<String>,
}

/// A message written by the person using a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostMessage {
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentKind {
    /// Driven over ACP; starts a [`SessionInterface::Agent`] session. A
    /// thread runs one agent at a time: starting another hands the thread
    /// over to it.
    Claude,
    /// Driven by the installed Codex app-server over stdio.
    Codex,
    /// An arbitrary program. Accepted only from clients on the daemon's machine.
    Custom { program: String, args: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartSession {
    pub agent: AgentKind,
    /// Zero selects the default terminal size.
    pub rows: u16,
    pub cols: u16,
}

/// How a session is driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionInterface {
    /// Raw output and typed input, through [`SessionInput`].
    Terminal,
    /// Prompts, replies and approvals, described by [`AgentState`].
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub thread_id: String,
    pub program: String,
    pub worktree_path: String,
    pub interface: SessionInterface,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInput {
    pub data: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSize {
    pub rows: u16,
    pub cols: u16,
}

/// Text sent to an agent. It is also saved as the user's message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPrompt {
    pub text: String,
}

/// The chosen [`PermissionChoice`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionAnswer {
    pub choice_id: String,
}

/// A single-use code, shown to the user as a QR code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingCode {
    pub code: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairRequest {
    pub code: String,
    pub device_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairResponse {
    pub device_id: String,
    /// The device's session token. The daemon keeps only its hash.
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub code: String,
    pub message: String,
    /// Present when `code == "project_untrusted"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    /// Present when `code == "project_untrusted"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inspection: Option<Box<ProjectInspection>>,
}

impl ApiError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            project_path: None,
            inspection: None,
        }
    }
}

/// Messages a client sends over the `/api/events` WebSocket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Must be the first message. Keeps tokens out of URLs and logs.
    Authenticate {
        token: String,
    },
    SessionInput {
        session_id: String,
        data: String,
    },
    ResizeSession {
        session_id: String,
        rows: u16,
        cols: u16,
    },
    Ping,
}

/// Messages the daemon pushes over the `/api/events` WebSocket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    Ready {
        protocol_version: u32,
    },
    ThreadCreated {
        thread: Thread,
    },
    /// A thread was renamed, by a person or from its first message.
    ThreadUpdated {
        thread: Thread,
    },
    ThreadDeleted {
        thread_id: String,
    },
    MessageAdded {
        message: Message,
    },
    MessageDeleted {
        thread_id: String,
        message_id: String,
    },
    SettingsChanged {
        settings: Settings,
    },
    ProjectTrustChanged {
        project_path: String,
        trusted: bool,
        trusted_at_ms: Option<i64>,
    },
    SessionStarted {
        session: Session,
    },
    SessionOutput {
        session_id: String,
        data: String,
    },
    SessionExited {
        session_id: String,
        thread_id: String,
        exit_code: Option<u32>,
    },
    /// One numbered change to an agent session's [`AgentState`].
    Agent {
        session_id: String,
        thread_id: String,
        seq: u64,
        change: AgentChange,
    },
    /// A worktree checkpoint was taken at the start or end of an agent turn.
    GitCheckpoint {
        checkpoint: TurnCheckpoint,
    },
    /// A thread's files, branch or remote changed; fetch its [`GitStatus`] again.
    GitChanged {
        thread_id: String,
    },
    /// The client fell behind and events were dropped; it should reload.
    Lagged {
        skipped: u64,
    },
    Pong,
    Error {
        error: ApiError,
    },
}

mod agent;
mod controls;
mod git;
mod modes;
mod thread;
mod trust;

pub use agent::*;
pub use controls::*;
pub use git::*;
pub use modes::*;
pub use thread::*;
pub use trust::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tagged_enums_have_a_stable_json_shape() {
        let agent: AgentKind = serde_json::from_str(r#"{"kind":"claude"}"#).unwrap();
        assert_eq!(agent, AgentKind::Claude);
        assert_eq!(
            serde_json::to_string(&ClientMessage::Ping).unwrap(),
            r#"{"type":"ping"}"#
        );
        let event = ServerEvent::SessionExited {
            session_id: "s".into(),
            thread_id: "t".into(),
            exit_code: None,
        };
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"session_exited","session_id":"s","thread_id":"t","exit_code":null}"#
        );
    }
}
