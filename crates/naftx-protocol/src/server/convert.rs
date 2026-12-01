//! Maps domain records onto wire types.

use naftx_core::config::Config;
use naftx_core::daemon::EngineEvent;
use naftx_core::db::{DeviceRecord, MessageRecord, Role, ThreadRecord};
use naftx_core::pty::{SessionEvent, SessionInfo};

use crate::{Device, Message, ServerEvent, Session, Settings, Thread};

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
