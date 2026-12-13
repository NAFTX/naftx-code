//! Maps domain records onto wire types.

use naftx_core::agent::{self, AgentUpdate};
use naftx_core::config::Config;
use naftx_core::daemon::EngineEvent;
use naftx_core::db::{DeviceRecord, MessageRecord, Role, ThreadRecord};
use naftx_core::pty::{SessionEvent, SessionInfo, SessionInterface};

use crate::{
    AgentChange, AgentMode, AgentOption, AgentSettings, AgentState, ChoiceKind, Device, Message,
    ModePreset, OptionCategory, OptionValue, PermissionChoice, PermissionRequest, PlanEntry,
    PlanPriority, PlanStatus, Provider, ServerEvent, Session, Settings, Thread, ToolActivity,
    ToolContent, ToolKind, ToolLocation, ToolStatus, TurnOutcome,
};

pub(super) fn provider(agent: agent::AgentKind) -> Provider {
    match agent {
        agent::AgentKind::Claude => Provider::Claude,
        agent::AgentKind::Codex => Provider::Codex,
    }
}

pub(super) fn thread(record: ThreadRecord) -> Thread {
    Thread {
        id: record.id,
        title: record.title,
        project_path: record.project_path,
        created_at_ms: record.created_at_ms,
        updated_at_ms: record.updated_at_ms,
        provider: record.agent.map(provider),
        permission_mode: super::modes::mode(record.permission_mode),
        plan: record.plan,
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
        provider: record.agent.map(provider),
        model: record.model,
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

fn tool_kind(kind: agent::ToolKind) -> ToolKind {
    match kind {
        agent::ToolKind::Read => ToolKind::Read,
        agent::ToolKind::Edit => ToolKind::Edit,
        agent::ToolKind::Delete => ToolKind::Delete,
        agent::ToolKind::Move => ToolKind::Move,
        agent::ToolKind::Search => ToolKind::Search,
        agent::ToolKind::Execute => ToolKind::Execute,
        agent::ToolKind::Think => ToolKind::Think,
        agent::ToolKind::Fetch => ToolKind::Fetch,
        agent::ToolKind::SwitchMode => ToolKind::SwitchMode,
        agent::ToolKind::Other => ToolKind::Other,
    }
}

fn tool_content(content: agent::ToolContent) -> ToolContent {
    match content {
        agent::ToolContent::Text(text) => ToolContent::Text { text },
        agent::ToolContent::Diff {
            path,
            old_text,
            new_text,
        } => ToolContent::Diff {
            path,
            old_text,
            new_text,
        },
        agent::ToolContent::Terminal { terminal_id } => ToolContent::Terminal { terminal_id },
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
        kind: tool_kind(tool.kind),
        locations: tool
            .locations
            .into_iter()
            .map(|location| ToolLocation {
                path: location.path,
                line: location.line,
            })
            .collect(),
        input: tool.input,
        content: tool.content.into_iter().map(tool_content).collect(),
    }
}

fn plan_entry(entry: agent::PlanEntry) -> PlanEntry {
    PlanEntry {
        content: entry.content,
        priority: match entry.priority {
            agent::PlanPriority::High => PlanPriority::High,
            agent::PlanPriority::Medium => PlanPriority::Medium,
            agent::PlanPriority::Low => PlanPriority::Low,
        },
        status: match entry.status {
            agent::PlanStatus::Pending => PlanStatus::Pending,
            agent::PlanStatus::InProgress => PlanStatus::InProgress,
            agent::PlanStatus::Completed => PlanStatus::Completed,
        },
    }
}

pub(super) fn agent_settings(settings: agent::AgentSettings) -> AgentSettings {
    let mode = |mode: agent::AgentMode| AgentMode {
        id: mode.id,
        name: mode.name,
        description: mode.description,
        preset: mode.preset.map(|preset| match preset {
            agent::ModePreset::Supervised => ModePreset::Supervised,
            agent::ModePreset::AutoAcceptEdits => ModePreset::AutoAcceptEdits,
            agent::ModePreset::FullAccess => ModePreset::FullAccess,
            agent::ModePreset::Plan => ModePreset::Plan,
        }),
    };
    let value = |value: agent::OptionValue| OptionValue {
        id: value.id,
        name: value.name,
        description: value.description,
        group: value.group,
    };
    let option = |option: agent::AgentOption| AgentOption {
        id: option.id,
        name: option.name,
        description: option.description,
        category: match option.category {
            agent::OptionCategory::Model => OptionCategory::Model,
            agent::OptionCategory::ModelConfig => OptionCategory::ModelConfig,
            agent::OptionCategory::ThoughtLevel => OptionCategory::ThoughtLevel,
            agent::OptionCategory::Other => OptionCategory::Other,
        },
        value: option.value,
        values: option.values.into_iter().map(value).collect(),
    };
    AgentSettings {
        modes: settings.modes.into_iter().map(mode).collect(),
        mode: settings.mode,
        options: settings.options.into_iter().map(option).collect(),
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
        thought: state.thought,
        plan: state.plan.into_iter().map(plan_entry).collect(),
        settings: agent_settings(state.settings),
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
        agent::AgentChange::Thought(text) => AgentChange::Thought { text },
        agent::AgentChange::Plan(entries) => AgentChange::Plan {
            entries: entries.into_iter().map(plan_entry).collect(),
        },
        agent::AgentChange::Settings(settings) => AgentChange::Settings {
            settings: agent_settings(settings),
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
        default_permission_mode: super::modes::mode(config.permission_mode),
        do_not_track: std::env::var_os("DO_NOT_TRACK").is_some_and(|value| value == "1"),
    }
}

/// `None` for events that are not forwarded to clients.
pub(super) fn event(event: EngineEvent) -> Option<ServerEvent> {
    Some(match event {
        EngineEvent::ThreadCreated(record) => ServerEvent::ThreadCreated {
            thread: thread(record),
        },
        EngineEvent::ThreadUpdated(record) => ServerEvent::ThreadUpdated {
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
