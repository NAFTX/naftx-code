//! The state of one agent session, updated by the agent and by clients.
//!
//! Every change is numbered and published while the state is locked, so a
//! snapshot and the stream of updates always agree.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use tokio::sync::mpsc::WeakUnboundedSender;

use agent_client_protocol::Agent;
use agent_client_protocol::v1::schema::{
    CancelNotification, ContentBlock, MessageId, PermissionOptionKind, PlanEntryPriority,
    PlanEntryStatus, RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionId, SessionNotification, SessionUpdate, ToolCallContent,
    ToolCallLocation, ToolCallStatus, ToolCallUpdateFields,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};

use super::connection::Command;
use super::controls::{ControlChange, Controls, MODE_KEY};
use super::modes::{self, PLAN_MODE};
use super::{
    AgentChange, AgentEvent, AgentKind, AgentSettings, AgentState, AgentUpdate, ChoiceKind,
    PermissionChoice, PermissionPrompt, PlanEntry, PlanPriority, PlanStatus, Sink, ToolActivity,
    ToolContent, ToolKind, ToolLocation, ToolStatus, TurnOutcome,
};
use crate::db::{MessageRecord, Role};
use crate::handoff::{PlanSummary, ToolSummary, TurnRecord};
use crate::{CoreError, Result};

/// Longer replies are saved in pieces.
const MAX_REPLY_BYTES: usize = 512 * 1024;
/// Reasoning past this is not shown.
const MAX_THOUGHT_BYTES: usize = 256 * 1024;
pub(super) const MAX_TITLE_CHARS: usize = 500;
pub(super) const MAX_DETAIL_CHARS: usize = 8000;
/// Each text or side of a diff a tool call shows.
pub(super) const MAX_CONTENT_CHARS: usize = 32_000;
pub(super) const MAX_CONTENT_ITEMS: usize = 20;
pub(super) const MAX_LOCATIONS: usize = 50;
/// How long putting a mode back may take.
const MODE_TIMEOUT: Duration = Duration::from_secs(30);
/// An agent that keeps raising its own mode past this is stopped.
const MAX_MODE_REVERTS: u8 = 3;

pub(super) struct Shared {
    pub(super) interrupt: tokio::sync::Notify,
    inner: Mutex<Inner>,
    sink: Sink,
    agent: AgentKind,
    /// The session's command queue, to put its mode back.
    control: OnceLock<(Weak<Shared>, WeakUnboundedSender<Command>)>,
}

type Answer = Box<dyn FnOnce(Option<String>) + Send>;

#[derive(Default)]
struct Inner {
    state: AgentState,
    /// Set once the agent session is open.
    link: Option<(ConnectionTo<Agent>, SessionId)>,
    /// Approval requests the agent is waiting on, by our request id.
    pending: HashMap<String, Answer>,
    turn_model: Option<String>,
    /// What each tool call of this turn is about to do, by tool call id.
    details: HashMap<String, String>,
    message_id: Option<MessageId>,
    /// The user message that opened the turn in progress.
    opener: Option<String>,
    controls: Controls,
    /// Modes being asked for, so that the agent may report them.
    expected: Vec<String>,
    /// The thread's permission mode, by the agent's id.
    permission_mode: String,
    /// A mode the agent reported and is being moved out of.
    overridden: Option<String>,
    reverts: u8,
    /// Approval requests that would end planning.
    plan_requests: HashSet<String>,
    plan_approved: bool,
    /// The session is being stopped because its mode could not be kept.
    halted: bool,
    cancelling: bool,
    stopping: bool,
}

pub(super) fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}… (shortened)", &text[..end]),
        None => text.to_owned(),
    }
}

fn tool_kind(kind: agent_client_protocol::v1::schema::ToolKind) -> ToolKind {
    use agent_client_protocol::v1::schema::ToolKind as Acp;
    match kind {
        Acp::Read => ToolKind::Read,
        Acp::Edit => ToolKind::Edit,
        Acp::Delete => ToolKind::Delete,
        Acp::Move => ToolKind::Move,
        Acp::Search => ToolKind::Search,
        Acp::Execute => ToolKind::Execute,
        Acp::Think => ToolKind::Think,
        Acp::Fetch => ToolKind::Fetch,
        Acp::SwitchMode => ToolKind::SwitchMode,
        _ => ToolKind::Other,
    }
}

fn locations(locations: &[ToolCallLocation]) -> Vec<ToolLocation> {
    locations
        .iter()
        .take(MAX_LOCATIONS)
        .map(|location| ToolLocation {
            path: location.path.display().to_string(),
            line: location.line,
        })
        .collect()
}

fn tool_content(content: &[ToolCallContent]) -> Vec<ToolContent> {
    content
        .iter()
        .filter_map(|item| match item {
            ToolCallContent::Content(content) => match &content.content {
                ContentBlock::Text(text) => {
                    Some(ToolContent::Text(shorten(&text.text, MAX_CONTENT_CHARS)))
                }
                _ => None,
            },
            ToolCallContent::Diff(diff) => Some(ToolContent::Diff {
                path: diff.path.display().to_string(),
                old_text: diff
                    .old_text
                    .as_deref()
                    .map(|old| shorten(old, MAX_CONTENT_CHARS)),
                new_text: shorten(&diff.new_text, MAX_CONTENT_CHARS),
            }),
            ToolCallContent::Terminal(terminal) => Some(ToolContent::Terminal {
                terminal_id: terminal.terminal_id.to_string(),
            }),
            _ => None,
        })
        .take(MAX_CONTENT_ITEMS)
        .collect()
}

/// The command a tool call runs, or else its arguments.
pub(super) fn summarize_input(input: Option<&serde_json::Value>) -> Option<String> {
    let input = input?;
    if let Some(command) = input.get("command").and_then(serde_json::Value::as_str) {
        return Some(shorten(command, MAX_DETAIL_CHARS));
    }
    if input.as_object().is_some_and(serde_json::Map::is_empty) || input.is_null() {
        return None;
    }
    let text = serde_json::to_string_pretty(input).ok()?;
    Some(shorten(&text, MAX_DETAIL_CHARS))
}

fn plan_entry(entry: &agent_client_protocol::v1::schema::PlanEntry) -> PlanEntry {
    PlanEntry {
        content: shorten(&entry.content, MAX_TITLE_CHARS),
        priority: match entry.priority {
            PlanEntryPriority::High => PlanPriority::High,
            PlanEntryPriority::Low => PlanPriority::Low,
            _ => PlanPriority::Medium,
        },
        status: match entry.status {
            PlanEntryStatus::InProgress => PlanStatus::InProgress,
            PlanEntryStatus::Completed => PlanStatus::Completed,
            _ => PlanStatus::Pending,
        },
    }
}

/// What a finished turn did, kept so that another session can be told.
fn turn_record(state: &AgentState) -> TurnRecord {
    TurnRecord {
        tools: state
            .tools
            .iter()
            .map(|tool| ToolSummary {
                kind: tool.kind.as_str().to_owned(),
                title: tool.title.clone(),
                paths: tool.locations.iter().map(ToolLocation::label).collect(),
                outcome: match tool.status {
                    ToolStatus::Completed => "completed",
                    ToolStatus::Failed => "failed",
                    ToolStatus::Pending | ToolStatus::Running => "not finished",
                }
                .to_owned(),
            })
            .collect(),
        plan: state
            .plan
            .iter()
            .map(|entry| PlanSummary {
                content: entry.content.clone(),
                status: entry.status.as_str().to_owned(),
            })
            .collect(),
    }
}

fn status(status: ToolCallStatus) -> ToolStatus {
    match status {
        ToolCallStatus::InProgress => ToolStatus::Running,
        ToolCallStatus::Completed => ToolStatus::Completed,
        ToolCallStatus::Failed => ToolStatus::Failed,
        _ => ToolStatus::Pending,
    }
}

fn choice_kind(kind: PermissionOptionKind) -> ChoiceKind {
    match kind {
        PermissionOptionKind::AllowOnce => ChoiceKind::AllowOnce,
        PermissionOptionKind::AllowAlways => ChoiceKind::AllowAlways,
        PermissionOptionKind::RejectAlways => ChoiceKind::RejectAlways,
        // An unknown kind is never presented as an approval.
        _ => ChoiceKind::RejectOnce,
    }
}

/// The command, file change or arguments a person is being asked to approve.
fn describe(fields: &ToolCallUpdateFields) -> Option<String> {
    let input = fields.raw_input.as_ref();
    if let Some(command) = input.and_then(|input| input.get("command")?.as_str()) {
        return Some(shorten(command, MAX_DETAIL_CHARS));
    }
    let changes: Vec<String> = fields
        .content
        .iter()
        .flatten()
        .filter_map(|content| match content {
            ToolCallContent::Diff(diff) => Some(match &diff.old_text {
                Some(old) => format!(
                    "{}\n--- before\n{old}\n+++ after\n{}",
                    diff.path.display(),
                    diff.new_text
                ),
                None => format!("{}\n+++ new\n{}", diff.path.display(), diff.new_text),
            }),
            _ => None,
        })
        .collect();
    if !changes.is_empty() {
        return Some(shorten(&changes.join("\n\n"), MAX_DETAIL_CHARS));
    }
    summarize_input(input)
}

fn answer(responder: Responder<RequestPermissionResponse>, outcome: RequestPermissionOutcome) {
    // Fails only if the agent has already gone away.
    let _ = responder.respond(RequestPermissionResponse::new(outcome));
}

impl Shared {
    pub(super) fn new(session_id: &str, thread_id: &str, agent: AgentKind, sink: Sink) -> Self {
        let state = AgentState {
            session_id: session_id.to_owned(),
            thread_id: thread_id.to_owned(),
            ..AgentState::default()
        };
        Self {
            interrupt: Default::default(),
            inner: Mutex::new(Inner {
                state,
                ..Inner::default()
            }),
            sink,
            agent,
            control: OnceLock::new(),
        }
    }

    /// Gives the state the means to send its session commands.
    pub(super) fn attach(&self, me: Weak<Self>, commands: WeakUnboundedSender<Command>) {
        let _ = self.control.set((me, commands));
    }

    pub(super) fn set_permission_mode_id(&self, mode: &str) {
        self.lock().permission_mode = mode.to_owned();
    }

    /// A client asked for `mode`.
    pub(super) fn expect_mode(&self, mode: &str) {
        let mut inner = self.lock();
        inner.expected.push(mode.to_owned());
        inner.reverts = 0;
        inner.plan_approved = false;
    }

    pub(super) fn mode_settled(&self, mode: &str) {
        let mut inner = self.lock();
        if let Some(index) = inner.expected.iter().position(|m| m == mode) {
            inner.expected.remove(index);
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish(&self, inner: &mut Inner, change: AgentChange) {
        inner.state.seq += 1;
        inner.state.apply(&change);
        (self.sink)(AgentEvent::Update(AgentUpdate {
            session_id: inner.state.session_id.clone(),
            thread_id: inner.state.thread_id.clone(),
            seq: inner.state.seq,
            change,
        }));
    }

    fn save(&self, inner: &Inner, role: Role, body: String) {
        let model = match role {
            Role::Agent => inner
                .turn_model
                .clone()
                .or_else(|| inner.state.settings.model().map(str::to_owned)),
            _ => None,
        };
        (self.sink)(AgentEvent::Message {
            thread_id: inner.state.thread_id.clone(),
            role,
            body,
            agent: Some(self.agent),
            model,
        });
    }

    /// Takes a change the agent confirmed, publishing it and remembering the
    /// new choices for the thread.
    fn change_controls(&self, inner: &mut Inner, change: ControlChange) {
        let before = inner.controls.remembered();
        let was = inner.controls.settings.mode.clone();
        inner.controls.apply(change);
        self.check_mode(inner, was);
        if inner.controls.settings == inner.state.settings {
            return;
        }
        let settings = inner.controls.settings.clone();
        self.publish(inner, AgentChange::Settings(settings));
        for (key, value) in inner.controls.remembered() {
            if key != MODE_KEY && !before.contains(&(key.clone(), value.clone())) {
                (self.sink)(AgentEvent::Setting {
                    thread_id: inner.state.thread_id.clone(),
                    agent: self.agent,
                    key,
                    value,
                });
            }
        }
    }

    /// Undoes a move, which no client asked for, to a mode that lets the
    /// agent do more, and returns to the thread's mode once an approved plan
    /// ends.
    fn check_mode(&self, inner: &mut Inner, was: Option<String>) {
        let (Some(was), Some(now)) = (was, inner.controls.settings.mode.clone()) else {
            return;
        };
        if was == now || now == PLAN_MODE || inner.expected.contains(&now) {
            return;
        }
        // The same move, reported a second way.
        if inner.overridden.as_ref() == Some(&now) {
            inner.controls.settings.mode = Some(was);
            return;
        }
        let back = if was == PLAN_MODE && inner.plan_approved {
            inner.plan_approved = false;
            (self.sink)(AgentEvent::PlanEnded {
                thread_id: inner.state.thread_id.clone(),
            });
            let chosen = inner.permission_mode.clone();
            let back = if inner.controls.has_mode(&chosen) {
                chosen
            } else {
                match inner.controls.supervised() {
                    Some(ask) => ask.to_owned(),
                    None => return,
                }
            };
            if back == now {
                return;
            }
            back
        } else if modes::reach(&now) > modes::reach(&was) {
            let back = inner.expected.last().cloned().unwrap_or(was);
            let note = format!(
                "The agent tried to switch to {}; kept {}",
                mode_name(inner, &now),
                mode_name(inner, &back),
            );
            self.save(inner, Role::System, note);
            inner.reverts += 1;
            if inner.reverts > MAX_MODE_REVERTS {
                self.halt(inner);
            }
            back
        } else {
            return;
        };
        inner.controls.settings.mode = Some(back.clone());
        inner.overridden = Some(now);
        if !inner.halted {
            self.request_mode(inner, back);
        }
    }

    fn send(&self, command: Command) -> bool {
        let commands = self.control.get().and_then(|(_, weak)| weak.upgrade());
        commands.is_some_and(|commands| commands.send(command).is_ok())
    }

    /// Puts the agent into `mode`, stopping it if it will not go.
    fn request_mode(&self, inner: &mut Inner, mode: String) {
        let Some((me, _)) = self.control.get() else {
            return;
        };
        let me = me.clone();
        let (reply, result) = mpsc::sync_channel(1);
        if !self.send(Command::SetMode(mode.clone(), reply)) {
            return;
        }
        inner.expected.push(mode.clone());
        std::thread::spawn(move || {
            let done = matches!(result.recv_timeout(MODE_TIMEOUT), Ok(Ok(())));
            let Some(shared) = me.upgrade() else {
                return;
            };
            shared.mode_settled(&mode);
            let mut inner = shared.lock();
            inner.overridden = None;
            if !done && !inner.stopping {
                shared.halt(&mut inner);
            }
        });
    }

    /// Ends a session whose mode cannot be kept.
    fn halt(&self, inner: &mut Inner) {
        if inner.halted {
            return;
        }
        inner.halted = true;
        inner.stopping = true;
        let note = format!(
            "{} would not stay in the chosen mode, so it was stopped.",
            self.agent.name()
        );
        self.save(inner, Role::System, note);
        self.send(Command::Stop);
    }

    pub(super) fn apply_controls(&self, change: ControlChange) {
        let mut inner = self.lock();
        self.change_controls(&mut inner, change);
    }

    pub(super) fn controls(&self) -> Controls {
        self.lock().controls.clone()
    }

    pub(super) fn settings(&self) -> AgentSettings {
        self.lock().state.settings.clone()
    }

    /// Saves the reply text accumulated so far as a message.
    fn commit(&self, inner: &mut Inner) {
        if inner.state.text.is_empty() {
            return;
        }
        if !inner.state.text.trim().is_empty() {
            let body = inner.state.text.clone();
            self.save(inner, Role::Agent, body);
        }
        self.publish(inner, AgentChange::TextCommitted);
    }

    fn dismiss_pending(&self, inner: &mut Inner) {
        let pending: Vec<_> = inner.pending.drain().collect();
        for (request_id, responder) in pending {
            responder(None);
            self.publish(inner, AgentChange::PermissionResolved { request_id });
        }
    }

    pub(super) fn connected(
        &self,
        connection: ConnectionTo<Agent>,
        session: SessionId,
        controls: Controls,
    ) {
        let mut inner = self.lock();
        inner.link = Some((connection, session));
        inner.state.settings = controls.settings.clone();
        inner.controls = controls;
    }

    pub(super) fn codex_connected(&self, settings: AgentSettings) {
        let mut inner = self.lock();
        inner.controls.settings = settings.clone();
        inner.state.settings = settings;
    }

    pub(super) fn codex_permission_violation(&self, reason: String) {
        let mut inner = self.lock();
        inner.stopping = true;
        inner.controls.settings.mode = inner.controls.supervised().map(str::to_owned);
        let settings = inner.controls.settings.clone();
        self.publish(&mut inner, AgentChange::Settings(settings));
        if inner.state.busy {
            self.finish_locked(&mut inner, TurnOutcome::Failed, Some(reason));
        } else {
            self.save(&inner, Role::System, reason);
        }
    }

    pub(super) fn cancelling(&self) -> bool {
        self.lock().cancelling
    }

    pub(super) fn ask(&self, prompt: PermissionPrompt, answer: Answer) {
        let mut inner = self.lock();
        if inner.cancelling || inner.stopping || !inner.state.busy {
            return answer(None);
        }
        inner.pending.insert(prompt.id.clone(), answer);
        self.publish(&mut inner, AgentChange::PermissionRequested(prompt));
    }

    pub(super) fn resolved(&self, request_id: String) {
        let mut inner = self.lock();
        if inner.pending.remove(&request_id).is_some() {
            self.publish(&mut inner, AgentChange::PermissionResolved { request_id });
        }
    }

    pub(super) fn codex_update(&self, change: AgentChange) {
        let mut inner = self.lock();
        match change {
            AgentChange::Tool(tool) => {
                self.commit(&mut inner);
                self.tool_changed(&mut inner, tool);
            }
            AgentChange::Thought(_) if inner.state.thought.len() >= MAX_THOUGHT_BYTES => (),
            AgentChange::TextCommitted => self.commit(&mut inner),
            _ => {
                self.publish(&mut inner, change);
                if inner.state.text.len() >= MAX_REPLY_BYTES {
                    self.commit(&mut inner);
                }
            }
        }
    }

    pub(super) fn snapshot(&self) -> AgentState {
        self.lock().state.clone()
    }

    pub(super) fn busy(&self) -> bool {
        self.lock().state.busy
    }

    pub(super) fn on_update(&self, notification: SessionNotification) {
        let mut inner = self.lock();
        let ours = inner
            .link
            .as_ref()
            .is_some_and(|(_, id)| *id == notification.session_id);
        if !ours {
            return;
        }
        match notification.update {
            SessionUpdate::AgentMessageChunk(chunk) => {
                let ContentBlock::Text(text) = chunk.content else {
                    return;
                };
                if chunk.message_id.is_some() && chunk.message_id != inner.message_id {
                    self.commit(&mut inner);
                    inner.message_id = chunk.message_id;
                }
                if !text.text.is_empty() {
                    self.publish(&mut inner, AgentChange::Text(text.text));
                }
                if inner.state.text.len() >= MAX_REPLY_BYTES {
                    self.commit(&mut inner);
                }
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                let ContentBlock::Text(text) = chunk.content else {
                    return;
                };
                if !text.text.is_empty() && inner.state.thought.len() < MAX_THOUGHT_BYTES {
                    self.publish(&mut inner, AgentChange::Thought(text.text));
                }
            }
            SessionUpdate::Plan(plan) => {
                let entries = plan.entries.iter().map(plan_entry).collect();
                self.publish(&mut inner, AgentChange::Plan(entries));
            }
            SessionUpdate::CurrentModeUpdate(update) => {
                let mode = update.current_mode_id.to_string();
                self.change_controls(&mut inner, ControlChange::Mode(mode));
            }
            SessionUpdate::ConfigOptionUpdate(update) => {
                let options = ControlChange::Options(update.config_options);
                self.change_controls(&mut inner, options);
            }
            SessionUpdate::ToolCall(call) => {
                self.commit(&mut inner);
                let id = call.tool_call_id.to_string();
                let tool = ToolActivity {
                    status: status(call.status),
                    kind: tool_kind(call.kind),
                    locations: locations(&call.locations),
                    input: summarize_input(call.raw_input.as_ref()),
                    content: tool_content(&call.content),
                    ..ToolActivity::new(id.clone(), shorten(&call.title, MAX_TITLE_CHARS))
                };
                let fields = ToolCallUpdateFields::new()
                    .raw_input(call.raw_input)
                    .content(call.content);
                if let Some(detail) = describe(&fields) {
                    inner.details.insert(id, detail);
                }
                self.tool_changed(&mut inner, tool);
            }
            SessionUpdate::ToolCallUpdate(update) => {
                let id = update.tool_call_id.to_string();
                let Some(mut tool) = inner.state.tools.iter().find(|t| t.id == id).cloned() else {
                    return;
                };
                if let Some(detail) = describe(&update.fields) {
                    inner.details.insert(id, detail);
                }
                if let Some(title) = &update.fields.title {
                    tool.title = shorten(title, MAX_TITLE_CHARS);
                }
                if let Some(new) = update.fields.status {
                    tool.status = status(new);
                }
                if let Some(kind) = update.fields.kind {
                    tool.kind = tool_kind(kind);
                }
                if let Some(new) = &update.fields.locations {
                    tool.locations = locations(new);
                }
                if let Some(input) = summarize_input(update.fields.raw_input.as_ref()) {
                    tool.input = Some(input);
                }
                if let Some(content) = &update.fields.content {
                    tool.content = tool_content(content);
                }
                self.tool_changed(&mut inner, tool);
            }
            _ => {}
        }
    }

    fn tool_changed(&self, inner: &mut Inner, tool: ToolActivity) {
        let previous = inner.state.tools.iter().find(|t| t.id == tool.id);
        if previous == Some(&tool) {
            return;
        }
        let just_finished =
            tool.status.is_finished() && !previous.is_some_and(|t| t.status.is_finished());
        if just_finished {
            let mark = if tool.status == ToolStatus::Completed {
                "✓"
            } else {
                "✗"
            };
            self.save(inner, Role::System, format!("{mark} {}", tool.title));
        }
        self.publish(inner, AgentChange::Tool(tool));
    }

    /// Holds the agent's request until a person answers it.
    pub(super) fn on_permission(
        &self,
        request: RequestPermissionRequest,
        responder: Responder<RequestPermissionResponse>,
    ) {
        let mut inner = self.lock();
        let ours = inner
            .link
            .as_ref()
            .is_some_and(|(_, id)| *id == request.session_id);
        if !ours || inner.cancelling || inner.stopping || request.options.is_empty() {
            return answer(responder, RequestPermissionOutcome::Cancelled);
        }
        let tool_id = request.tool_call.tool_call_id.to_string();
        let fields = &request.tool_call.fields;
        let title = fields
            .title
            .clone()
            .or_else(|| {
                let tool = inner.state.tools.iter().find(|t| t.id == tool_id)?;
                Some(tool.title.clone())
            })
            .unwrap_or_else(|| "Use a tool".to_owned());
        let detail = describe(fields)
            .or_else(|| inner.details.get(&tool_id).cloned())
            .unwrap_or_default();
        let choices = request
            .options
            .iter()
            .map(|option| PermissionChoice {
                id: option.option_id.to_string(),
                name: option.name.clone(),
                kind: choice_kind(option.kind),
            })
            .collect();
        let prompt = PermissionPrompt {
            id: uuid::Uuid::new_v4().to_string(),
            title: shorten(&title, MAX_TITLE_CHARS),
            detail,
            choices,
        };
        let switches_mode = fields.kind
            == Some(agent_client_protocol::v1::schema::ToolKind::SwitchMode)
            || inner
                .state
                .tools
                .iter()
                .any(|tool| tool.id == tool_id && tool.kind == ToolKind::SwitchMode);
        if switches_mode && inner.state.settings.mode.as_deref() == Some(PLAN_MODE) {
            inner.plan_requests.insert(prompt.id.clone());
        }
        inner.pending.insert(
            prompt.id.clone(),
            Box::new(move |choice| {
                let outcome = choice
                    .map(|id| {
                        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id))
                    })
                    .unwrap_or(RequestPermissionOutcome::Cancelled);
                answer(responder, outcome);
            }),
        );
        self.publish(&mut inner, AgentChange::PermissionRequested(prompt));
    }

    pub(super) fn respond(&self, request_id: &str, choice_id: &str) -> Result<()> {
        let mut inner = self.lock();
        let prompt = inner
            .state
            .permissions
            .iter()
            .find(|prompt| prompt.id == request_id)
            .ok_or(CoreError::NotFound("approval request"))?;
        let Some(choice) = prompt.choices.iter().find(|choice| choice.id == choice_id) else {
            return Err(CoreError::Invalid("not one of the offered choices".into()));
        };
        let allows = matches!(choice.kind, ChoiceKind::AllowOnce | ChoiceKind::AllowAlways);
        let responder = inner
            .pending
            .remove(request_id)
            .ok_or(CoreError::NotFound("approval request"))?;
        if inner.plan_requests.remove(request_id) && allows {
            inner.plan_approved = true;
        }
        responder(Some(choice_id.to_owned()));
        let request_id = request_id.to_owned();
        self.publish(&mut inner, AgentChange::PermissionResolved { request_id });
        Ok(())
    }

    /// Starts a turn, first running `record` so that nothing is saved when the
    /// agent is not free to take it.
    pub(super) fn begin(
        &self,
        record: impl FnOnce() -> Result<MessageRecord>,
    ) -> Result<MessageRecord> {
        let mut inner = self.lock();
        if inner.state.busy || inner.stopping {
            return Err(CoreError::Busy);
        }
        // Text that arrived between turns comes before the new message.
        self.commit(&mut inner);
        let recorded = record()?;
        inner.opener = Some(recorded.id.clone());
        inner.cancelling = false;
        inner.details.clear();
        inner.turn_model = (self.agent == AgentKind::Codex)
            .then(|| inner.state.settings.model().map(str::to_owned))
            .flatten();
        inner.message_id = None;
        inner.plan_requests.clear();
        inner.plan_approved = false;
        inner.reverts = 0;
        self.publish(&mut inner, AgentChange::TurnStarted);
        Ok(recorded)
    }

    /// Asks the agent to abandon the turn. It ends when the agent says so.
    pub(super) fn cancel(&self) {
        let mut inner = self.lock();
        if !inner.state.busy && inner.pending.is_empty() {
            return;
        }
        inner.cancelling = inner.state.busy;
        self.dismiss_pending(&mut inner);
        if self.agent == AgentKind::Codex {
            self.interrupt.notify_one();
        }
        if let Some((connection, session)) = &inner.link {
            let _ = connection.send_notification(CancelNotification::new(session.clone()));
        }
    }

    /// Ends the turn in progress. Does nothing if there is none.
    pub(super) fn finish(&self, outcome: TurnOutcome, detail: Option<String>) {
        let mut inner = self.lock();
        self.finish_locked(&mut inner, outcome, detail);
    }

    fn finish_locked(&self, inner: &mut Inner, outcome: TurnOutcome, detail: Option<String>) {
        if !inner.state.busy {
            return;
        }
        self.commit(inner);
        self.dismiss_pending(inner);
        inner.cancelling = false;
        let name = self.agent.name();
        let notice = match (outcome, &detail) {
            (TurnOutcome::Completed, _) => None,
            (TurnOutcome::Cancelled, _) if inner.halted => None,
            (TurnOutcome::Cancelled, _) => Some("Stopped by you.".to_owned()),
            (TurnOutcome::LimitReached, _) => Some(format!("{name} reached a limit and stopped.")),
            (TurnOutcome::Refused, _) => Some(format!("{name} declined to continue.")),
            (TurnOutcome::Failed, Some(reason)) => {
                Some(format!("{name} could not finish: {reason}"))
            }
            (TurnOutcome::Failed, None) => Some(format!("{name} could not finish.")),
        };
        if let Some(notice) = notice {
            self.save(inner, Role::System, notice);
        }
        let record = turn_record(&inner.state);
        if let Some(user_message_id) = inner.opener.take()
            && !record.is_empty()
        {
            (self.sink)(AgentEvent::Turn {
                thread_id: inner.state.thread_id.clone(),
                user_message_id,
                agent: self.agent,
                model: inner
                    .turn_model
                    .clone()
                    .or_else(|| inner.state.settings.model().map(str::to_owned)),
                record,
            });
        }
        self.publish(inner, AgentChange::TurnEnded { outcome, detail });
    }

    /// Records that the session is ending because a client asked.
    pub(super) fn stopping(&self) {
        self.lock().stopping = true;
    }

    pub(super) fn is_stopping(&self) -> bool {
        self.lock().stopping
    }

    /// Settles everything once the agent is gone.
    pub(super) fn close(&self) {
        let mut inner = self.lock();
        let asked = inner.stopping;
        if inner.state.busy {
            if asked {
                self.finish_locked(&mut inner, TurnOutcome::Cancelled, None);
            } else {
                let reason = Some(format!("{} stopped unexpectedly.", self.agent.name()));
                self.finish_locked(&mut inner, TurnOutcome::Failed, reason);
            }
        } else {
            self.commit(&mut inner);
            self.dismiss_pending(&mut inner);
            if !asked {
                let notice = format!("{} stopped unexpectedly.", self.agent.name());
                self.save(&inner, Role::System, notice);
            }
        }
        inner.link = None;
    }
}

fn mode_name(inner: &Inner, id: &str) -> String {
    let modes = &inner.controls.settings.modes;
    modes
        .iter()
        .find(|mode| mode.id == id)
        .map_or_else(|| id.to_owned(), |mode| mode.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortens_on_character_boundaries() {
        assert_eq!(shorten("abc", 3), "abc");
        assert_eq!(shorten("é€xyz", 2), "é€… (shortened)");
    }

    #[test]
    fn approvals_show_the_command_before_other_input() {
        let input = serde_json::json!({"command": "rm -rf build", "description": "tidy"});
        let fields = ToolCallUpdateFields::new().raw_input(input);
        assert_eq!(describe(&fields).as_deref(), Some("rm -rf build"));

        let empty = ToolCallUpdateFields::new().raw_input(serde_json::json!({}));
        assert_eq!(describe(&empty), None);
    }
}
