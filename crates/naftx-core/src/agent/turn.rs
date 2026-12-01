//! The state of one agent session, updated by the agent and by clients.
//!
//! Every change is numbered and published while the state is locked, so a
//! snapshot and the stream of updates always agree.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use agent_client_protocol::Agent;
use agent_client_protocol::v1::schema::{
    CancelNotification, ContentBlock, MessageId, PermissionOptionKind, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome, SessionId,
    SessionNotification, SessionUpdate, ToolCallContent, ToolCallStatus, ToolCallUpdateFields,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};

use super::{
    AgentChange, AgentEvent, AgentState, AgentUpdate, ChoiceKind, PermissionChoice,
    PermissionPrompt, Sink, ToolActivity, ToolStatus, TurnOutcome,
};
use crate::db::Role;
use crate::{CoreError, Result};

/// Longer replies are saved in pieces.
const MAX_REPLY_BYTES: usize = 512 * 1024;
const MAX_TITLE_CHARS: usize = 500;
const MAX_DETAIL_CHARS: usize = 8000;
const STOPPED_UNEXPECTEDLY: &str = "Claude stopped unexpectedly.";

pub(super) struct Shared {
    inner: Mutex<Inner>,
    sink: Sink,
}

#[derive(Default)]
struct Inner {
    state: AgentState,
    /// Set once the agent session is open.
    link: Option<(ConnectionTo<Agent>, SessionId)>,
    /// Approval requests the agent is waiting on, by our request id.
    pending: HashMap<String, Responder<RequestPermissionResponse>>,
    /// What each tool call of this turn is about to do, by tool call id.
    details: HashMap<String, String>,
    message_id: Option<MessageId>,
    cancelling: bool,
    stopping: bool,
}

fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}… (shortened)", &text[..end]),
        None => text.to_owned(),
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
    let input = input.filter(|input| input.as_object().is_none_or(|map| !map.is_empty()))?;
    let text = serde_json::to_string_pretty(input).ok()?;
    Some(shorten(&text, MAX_DETAIL_CHARS))
}

fn answer(responder: Responder<RequestPermissionResponse>, outcome: RequestPermissionOutcome) {
    // Fails only if the agent has already gone away.
    let _ = responder.respond(RequestPermissionResponse::new(outcome));
}

impl Shared {
    pub(super) fn new(session_id: &str, thread_id: &str, sink: Sink) -> Self {
        let state = AgentState {
            session_id: session_id.to_owned(),
            thread_id: thread_id.to_owned(),
            ..AgentState::default()
        };
        Self {
            inner: Mutex::new(Inner {
                state,
                ..Inner::default()
            }),
            sink,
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
        (self.sink)(AgentEvent::Message {
            thread_id: inner.state.thread_id.clone(),
            role,
            body,
        });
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
            answer(responder, RequestPermissionOutcome::Cancelled);
            self.publish(inner, AgentChange::PermissionResolved { request_id });
        }
    }

    pub(super) fn connected(&self, connection: ConnectionTo<Agent>, session: SessionId) {
        self.lock().link = Some((connection, session));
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
            SessionUpdate::ToolCall(call) => {
                self.commit(&mut inner);
                let id = call.tool_call_id.to_string();
                let fields = ToolCallUpdateFields::new()
                    .raw_input(call.raw_input)
                    .content(call.content);
                if let Some(detail) = describe(&fields) {
                    inner.details.insert(id.clone(), detail);
                }
                let tool = ToolActivity {
                    id,
                    title: shorten(&call.title, MAX_TITLE_CHARS),
                    status: status(call.status),
                };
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
        inner.pending.insert(prompt.id.clone(), responder);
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
        let selected = SelectedPermissionOutcome::new(choice_id.to_owned());
        answer(responder, RequestPermissionOutcome::Selected(selected));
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
        let notice = match (outcome, &detail) {
            (TurnOutcome::Completed, _) => None,
            (TurnOutcome::Cancelled, _) => Some("Stopped by you.".to_owned()),
            (TurnOutcome::LimitReached, _) => Some("Claude reached a limit and stopped.".into()),
            (TurnOutcome::Refused, _) => Some("Claude declined to continue.".to_owned()),
            (TurnOutcome::Failed, Some(reason)) => {
                Some(format!("Claude could not finish: {reason}"))
            }
            (TurnOutcome::Failed, None) => Some("Claude could not finish.".to_owned()),
        };
        if let Some(notice) = notice {
            self.save(inner, Role::System, notice);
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
                let reason = Some(STOPPED_UNEXPECTEDLY.to_owned());
                self.finish_locked(&mut inner, TurnOutcome::Failed, reason);
            }
        } else {
            self.commit(&mut inner);
            self.dismiss_pending(&mut inner);
            if !asked {
                self.save(&inner, Role::System, STOPPED_UNEXPECTEDLY.to_owned());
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
