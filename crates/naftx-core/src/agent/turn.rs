//! The state of one agent session, updated by the agent and by clients.
//!
//! Every change is numbered and published while the state is locked, so a
//! snapshot and the stream of updates always agree.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use agent_client_protocol::Agent;
use agent_client_protocol::v1::schema::{
    CancelNotification, ContentBlock, MessageId, PermissionOptionKind, PlanEntryPriority,
    PlanEntryStatus, RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionId, SessionNotification, SessionUpdate, ToolCallContent,
    ToolCallLocation, ToolCallStatus, ToolCallUpdateFields,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};

use super::controls::{ControlChange, Controls};
use super::{
    AgentChange, AgentEvent, AgentKind, AgentSettings, AgentState, AgentUpdate, ChoiceKind,
    PermissionChoice, PermissionPrompt, PlanEntry, PlanPriority, PlanStatus, Sink, ToolActivity,
    ToolContent, ToolKind, ToolLocation, ToolStatus, TurnOutcome,
};
use crate::db::Role;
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

pub(super) struct Shared {
    pub(super) interrupt: tokio::sync::Notify,
    inner: Mutex<Inner>,
    sink: Sink,
    agent: AgentKind,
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
    controls: Controls,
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
        inner.controls.apply(change);
        if inner.controls.settings == inner.state.settings {
            return;
        }
        let settings = inner.controls.settings.clone();
        self.publish(inner, AgentChange::Settings(settings));
        for (key, value) in inner.controls.remembered() {
            if !before.contains(&(key.clone(), value.clone())) {
                (self.sink)(AgentEvent::Setting {
                    thread_id: inner.state.thread_id.clone(),
                    agent: self.agent,
                    key,
                    value,
                });
            }
        }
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
        if !prompt.choices.iter().any(|choice| choice.id == choice_id) {
            return Err(CoreError::Invalid("not one of the offered choices".into()));
        }
        let responder = inner
            .pending
            .remove(request_id)
            .ok_or(CoreError::NotFound("approval request"))?;
        responder(Some(choice_id.to_owned()));
        let request_id = request_id.to_owned();
        self.publish(&mut inner, AgentChange::PermissionResolved { request_id });
        Ok(())
    }

    /// Starts a turn, first running `record` so that nothing is saved when the
    /// agent is not free to take it.
    pub(super) fn begin<T>(&self, record: impl FnOnce() -> Result<T>) -> Result<T> {
        let mut inner = self.lock();
        if inner.state.busy || inner.stopping {
            return Err(CoreError::Busy);
        }
        // Text that arrived between turns comes before the new message.
        self.commit(&mut inner);
        let recorded = record()?;
        inner.cancelling = false;
        inner.details.clear();
        inner.turn_model = (self.agent == AgentKind::Codex)
            .then(|| inner.state.settings.model().map(str::to_owned))
            .flatten();
        inner.message_id = None;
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
        if !record.is_empty() {
            (self.sink)(AgentEvent::Turn {
                thread_id: inner.state.thread_id.clone(),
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
