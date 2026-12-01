//! The view model: a pure projection of daemon state, independent of GPUI.

use naftx_protocol::{Message, ServerEvent, Settings, Thread};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum Connection {
    #[default]
    Connecting,
    Online,
    Offline(String),
}

/// Follow-up work the UI must do after a state change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    None,
    /// Fetch the selected thread's messages.
    LoadMessages,
    /// Events were dropped; fetch everything again.
    Resync,
}

#[derive(Debug, Default)]
pub struct ViewState {
    pub connection: Connection,
    pub settings: Option<Settings>,
    /// Most recently active first.
    pub threads: Vec<Thread>,
    pub selected: Option<String>,
    /// Messages of the selected thread, oldest first.
    pub messages: Vec<Message>,
}

impl ViewState {
    /// True until the daemon reports that the first-boot choice was recorded.
    pub fn needs_privacy_prompt(&self) -> bool {
        self.connection == Connection::Online
            && self
                .settings
                .as_ref()
                .is_some_and(|settings| !settings.privacy_prompt_answered)
    }

    pub fn selected_thread(&self) -> Option<&Thread> {
        let id = self.selected.as_deref()?;
        self.threads.iter().find(|thread| thread.id == id)
    }

    pub fn connected(&mut self, settings: Settings, threads: Vec<Thread>) -> Effect {
        self.connection = Connection::Online;
        self.settings = Some(settings);
        self.replace_threads(threads)
    }

    pub fn disconnected(&mut self, reason: String) {
        self.connection = Connection::Offline(reason);
    }

    pub fn replace_threads(&mut self, threads: Vec<Thread>) -> Effect {
        self.threads = threads;
        if self.selected_thread().is_none() {
            self.selected = self.threads.first().map(|thread| thread.id.clone());
            self.messages.clear();
        }
        if self.selected.is_some() {
            Effect::LoadMessages
        } else {
            Effect::None
        }
    }

    pub fn select(&mut self, thread_id: &str) -> Effect {
        if self.selected.as_deref() == Some(thread_id) {
            return Effect::None;
        }
        self.selected = Some(thread_id.to_owned());
        self.messages.clear();
        Effect::LoadMessages
    }

    /// Applies a fetched history, ignoring it if the selection has moved on.
    pub fn messages_loaded(&mut self, thread_id: &str, messages: Vec<Message>) {
        if self.selected.as_deref() == Some(thread_id) {
            self.messages = messages;
        }
    }

    pub fn add_message(&mut self, message: Message) {
        if let Some(thread) = self.threads.iter_mut().find(|t| t.id == message.thread_id) {
            thread.updated_at_ms = thread.updated_at_ms.max(message.created_at_ms);
        }
        self.sort_threads();
        // The reply to our own request and the broadcast may both arrive.
        if self.selected.as_ref() == Some(&message.thread_id)
            && !self.messages.iter().any(|m| m.id == message.id)
        {
            self.messages.push(message);
        }
    }

    pub fn add_thread(&mut self, thread: Thread) {
        if !self.threads.iter().any(|t| t.id == thread.id) {
            self.threads.push(thread);
            self.sort_threads();
        }
    }

    fn sort_threads(&mut self) {
        self.threads
            .sort_by_key(|thread| std::cmp::Reverse(thread.updated_at_ms));
    }

    pub fn apply(&mut self, event: ServerEvent) -> Effect {
        match event {
            ServerEvent::ThreadCreated { thread } => {
                self.add_thread(thread);
                if self.selected.is_none() {
                    self.selected = self.threads.first().map(|t| t.id.clone());
                    return Effect::LoadMessages;
                }
            }
            ServerEvent::ThreadDeleted { thread_id } => {
                let mut remaining = std::mem::take(&mut self.threads);
                remaining.retain(|thread| thread.id != thread_id);
                if self.selected.as_ref() == Some(&thread_id) {
                    return self.replace_threads(remaining);
                }
                self.threads = remaining;
            }
            ServerEvent::MessageAdded { message } => self.add_message(message),
            ServerEvent::MessageDeleted { message_id, .. } => {
                self.messages.retain(|message| message.id != message_id);
            }
            ServerEvent::SettingsChanged { settings } => self.settings = Some(settings),
            ServerEvent::Lagged { .. } => return Effect::Resync,
            // Terminal output is not rendered by this shell yet.
            ServerEvent::Ready { .. }
            | ServerEvent::SessionStarted { .. }
            | ServerEvent::SessionOutput { .. }
            | ServerEvent::SessionExited { .. }
            | ServerEvent::Pong
            | ServerEvent::Error { .. } => {}
        }
        Effect::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use naftx_protocol::Role;

    fn settings(answered: bool) -> Settings {
        Settings {
            telemetry_enabled: false,
            privacy_prompt_answered: answered,
            theme: "naftx-night".into(),
            do_not_track: false,
        }
    }

    fn thread(id: &str, updated: i64) -> Thread {
        Thread {
            id: id.into(),
            title: id.into(),
            project_path: "/p".into(),
            created_at_ms: 0,
            updated_at_ms: updated,
        }
    }

    fn message(id: &str, thread_id: &str, at: i64) -> Message {
        Message {
            id: id.into(),
            thread_id: thread_id.into(),
            role: Role::User,
            body: id.into(),
            created_at_ms: at,
        }
    }

    #[test]
    fn prompts_once_and_only_when_connected() {
        let mut state = ViewState::default();
        assert!(!state.needs_privacy_prompt());
        state.connected(settings(false), vec![]);
        assert!(state.needs_privacy_prompt());
        state.apply(ServerEvent::SettingsChanged {
            settings: settings(true),
        });
        assert!(!state.needs_privacy_prompt());

        // A later launch never prompts again.
        let mut relaunched = ViewState::default();
        relaunched.connected(settings(true), vec![]);
        assert!(!relaunched.needs_privacy_prompt());
    }

    #[test]
    fn selects_the_first_thread_and_keeps_a_valid_selection() {
        let mut state = ViewState::default();
        let effect = state.connected(settings(true), vec![thread("a", 2), thread("b", 1)]);
        assert_eq!(effect, Effect::LoadMessages);
        assert_eq!(state.selected.as_deref(), Some("a"));

        state.select("b");
        state.replace_threads(vec![thread("a", 2), thread("b", 1)]);
        assert_eq!(state.selected.as_deref(), Some("b"));

        state.apply(ServerEvent::ThreadDeleted {
            thread_id: "b".into(),
        });
        assert_eq!(state.selected.as_deref(), Some("a"));
    }

    #[test]
    fn deduplicates_messages_and_reorders_threads() {
        let mut state = ViewState::default();
        state.connected(settings(true), vec![thread("a", 2), thread("b", 1)]);
        state.select("b");
        state.add_message(message("m", "b", 10));
        state.apply(ServerEvent::MessageAdded {
            message: message("m", "b", 10),
        });
        assert_eq!(state.messages.len(), 1);
        assert_eq!(state.threads[0].id, "b");

        state.apply(ServerEvent::MessageDeleted {
            thread_id: "b".into(),
            message_id: "m".into(),
        });
        assert!(state.messages.is_empty());
    }

    #[test]
    fn ignores_history_for_a_deselected_thread() {
        let mut state = ViewState::default();
        state.connected(settings(true), vec![thread("a", 2), thread("b", 1)]);
        state.select("b");
        state.messages_loaded("a", vec![message("m", "a", 1)]);
        assert!(state.messages.is_empty());
    }
}
