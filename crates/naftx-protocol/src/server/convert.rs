//! Maps domain records onto wire types.

use naftx_core::agent::{self, AgentUpdate};
use naftx_core::config::Config;
use naftx_core::daemon::EngineEvent;
use naftx_core::db::{DeviceRecord, MessageRecord, Role, ThreadRecord};
use naftx_core::pty::{SessionEvent, SessionInfo, SessionInterface};

use crate::{
    AgentChange, AgentState, ChoiceKind, Device, Message, PermissionChoice, PermissionRequest,
    ServerEvent, Session, Settings, Thread, ToolActivity, ToolStatus, TurnOutcome,
};

pub(super) fn thread(record: ThreadRecord) -> Thread {
    Thread {
        id: record.id,
        title: record.title,
        project_path: record.project_path,
        created_at_ms: record.created_at_ms,
        updated_at_ms: record.updated_at_ms,
    }
}

pub(super) fn message(record: MessageRecord) -> Message {
    Message {
        id: record.id,
        thread_id: record.thread_id,
        role: match record.role {
            Role::User => crate::Role::User,
            Role::Agent => crate::Role::Agent,
            Role::System => crate::Role::System,
        },
        body: record.body,
        created_at_ms: record.created_at_ms,
    }
}

pub(super) fn device(record: DeviceRecord) -> Device {
    Device {
        id: record.id,
        name: record.name,
        created_at_ms: record.created_at_ms,
    }
}

pub(super) fn session(info: SessionInfo) -> Session {
    Session {
        id: info.id,
        thread_id: info.thread_id,
        program: info.program,
        worktree_path: info.worktree_path,
        interface: match info.interface {
            SessionInterface::Terminal => crate::SessionInterface::Terminal,
            SessionInterface::Agent => crate::SessionInterface::Agent,
        },
    }
}

fn tool(tool: agent::ToolActivity) -> ToolActivity {
    ToolActivity {
        id: tool.id,
        title: tool.title,
        status: match tool.status {
            agent::ToolStatus::Pending => ToolStatus::Pending,
            agent::ToolStatus::Running => ToolStatus::Running,
            agent::ToolStatus::Completed => ToolStatus::Completed,
            agent::ToolStatus::Failed => ToolStatus::Failed,
        },
    }
}

fn choice(choice: agent::PermissionChoice) -> PermissionChoice {
    PermissionChoice {
        id: choice.id,
        name: choice.name,
        kind: match choice.kind {
            agent::ChoiceKind::AllowOnce => ChoiceKind::AllowOnce,
            agent::ChoiceKind::AllowAlways => ChoiceKind::AllowAlways,
            agent::ChoiceKind::RejectOnce => ChoiceKind::RejectOnce,
            agent::ChoiceKind::RejectAlways => ChoiceKind::RejectAlways,
        },
    }
}

fn permission(prompt: agent::PermissionPrompt) -> PermissionRequest {
    PermissionRequest {
        id: prompt.id,
        title: prompt.title,
        detail: prompt.detail,
        choices: prompt.choices.into_iter().map(choice).collect(),
    }
}

pub(super) fn agent_state(state: agent::AgentState) -> AgentState {
    AgentState {
        session_id: state.session_id,
        thread_id: state.thread_id,
        seq: state.seq,
        busy: state.busy,
        text: state.text,
        tools: state.tools.into_iter().map(tool).collect(),
        permissions: state.permissions.into_iter().map(permission).collect(),
    }
}

fn agent_update(update: AgentUpdate) -> ServerEvent {
    let change = match update.change {
        agent::AgentChange::TurnStarted => AgentChange::TurnStarted,
        agent::AgentChange::Text(text) => AgentChange::Text { text },
        agent::AgentChange::TextCommitted => AgentChange::TextCommitted,
        agent::AgentChange::Tool(activity) => AgentChange::Tool {
            tool: tool(activity),
        },
        agent::AgentChange::PermissionRequested(prompt) => AgentChange::PermissionRequested {
            request: permission(prompt),
        },
        agent::AgentChange::PermissionResolved { request_id } => {
            AgentChange::PermissionResolved { request_id }
        }
        agent::AgentChange::TurnEnded { outcome, detail } => AgentChange::TurnEnded {
            outcome: match outcome {
                agent::TurnOutcome::Completed => TurnOutcome::Completed,
                agent::TurnOutcome::Cancelled => TurnOutcome::Cancelled,
                agent::TurnOutcome::LimitReached => TurnOutcome::LimitReached,
                agent::TurnOutcome::Refused => TurnOutcome::Refused,
                agent::TurnOutcome::Failed => TurnOutcome::Failed,
            },
            detail,
        },
    };
    ServerEvent::Agent {
        session_id: update.session_id,
        thread_id: update.thread_id,
        seq: update.seq,
        change,
    }
}

pub(super) fn settings(config: Config) -> Settings {
    Settings {
        telemetry_enabled: config.telemetry_enabled,
        privacy_prompt_answered: config.privacy_prompt_answered,
        theme: config.theme,
        do_not_track: std::env::var_os("DO_NOT_TRACK").is_some_and(|value| value == "1"),
    }
}

/// `None` for events that are not forwarded to clients.
pub(super) fn event(event: EngineEvent) -> Option<ServerEvent> {
    Some(match event {
        EngineEvent::ThreadCreated(record) => ServerEvent::ThreadCreated {
            thread: thread(record),
        },
        EngineEvent::ThreadDeleted { thread_id } => ServerEvent::ThreadDeleted { thread_id },
        EngineEvent::MessageAdded(record) => ServerEvent::MessageAdded {
            message: message(record),
        },
        EngineEvent::MessageDeleted { thread_id, id } => ServerEvent::MessageDeleted {
            thread_id,
            message_id: id,
        },
        EngineEvent::SettingsChanged(config) => ServerEvent::SettingsChanged {
            settings: settings(config),
        },
        EngineEvent::DeviceRevoked { .. } => return None,
        EngineEvent::ProjectTrustChanged {
            project_path,
            trusted,
            trusted_at_ms,
        } => ServerEvent::ProjectTrustChanged {
            project_path,
            trusted,
            trusted_at_ms,
        },
        EngineEvent::GitCheckpoint(turn) => ServerEvent::GitCheckpoint {
            checkpoint: super::git::checkpoint(turn),
        },
        EngineEvent::GitChanged { thread_id } => ServerEvent::GitChanged { thread_id },
        EngineEvent::Agent(update) => agent_update(update),
        EngineEvent::Session(SessionEvent::Started(info)) => ServerEvent::SessionStarted {
            session: session(info),
        },
        EngineEvent::Session(SessionEvent::Output { session_id, data }) => {
            ServerEvent::SessionOutput { session_id, data }
        }
        EngineEvent::Session(SessionEvent::Exited {
            session_id,
            thread_id,
            exit_code,
        }) => ServerEvent::SessionExited {
            session_id,
            thread_id,
            exit_code,
        },
    })
}
