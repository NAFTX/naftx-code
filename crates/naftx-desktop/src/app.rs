//! The root view: owns the view model and sends every mutation to the daemon.

use std::collections::{HashMap, HashSet};

use async_channel::Receiver;
use gpui::{
    AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement as _, Render,
    Styled as _, Subscription, Window, div,
};
use naftx_protocol::client::{Client, ClientError};
use naftx_protocol::{AgentKind, Message, ModePreset, Provider, SessionInterface};

use crate::backend::Update;
use crate::state::{Effect, ListChange, ShownMessages, ViewState};
use crate::ui::list::MessageList;
use crate::ui::text_input::{TextInputEvent, TextInputState};
use crate::{theme, views};

/// A message box. Each thread has its own, so that unsent text, the cursor and
/// undo history stay with the thread they were typed in.
struct Composer {
    input: Entity<TextInputState>,
    _on_enter: Subscription,
}

/// Outgoing daemon calls recorded during headless GPUI tests.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordedCall {
    StartSession {
        thread_id: String,
        agent: AgentKind,
    },
    AnswerPermission {
        session_id: String,
        request_id: String,
        choice_id: String,
    },
    CancelTurn {
        session_id: String,
    },
    SetAgentMode {
        session_id: String,
        mode_id: String,
    },
    SetAgentOption {
        session_id: String,
        option_id: String,
        value: String,
    },
    RenameThread {
        thread_id: String,
        title: String,
    },
}

pub struct Shell {
    pub state: ViewState,
    /// Conversation pane state (markdown/diff caches, pickers, rename).
    pub chat: views::chat::ChatState,
    /// Scroll position of the message list. It follows new messages unless the
    /// reader has scrolled up.
    pub scroller: MessageList,
    /// The most recent failed action.
    pub notice: Option<String>,
    /// A message or privacy choice is on its way to the daemon.
    pub busy: bool,
    /// The thread whose agent is being started.
    pub starting: Option<String>,
    /// Approval requests with an answer on its way to the daemon.
    pub answering: HashSet<String>,
    /// Agent sessions being stopped.
    pub stopping: HashSet<String>,
    #[cfg(test)]
    pub recorded_calls: Vec<RecordedCall>,
    client: Option<Client>,
    requested_thread: Option<String>,
    /// By thread id.
    composers: HashMap<String, Composer>,
    /// Shown, disabled, while no thread is selected.
    idle_composer: Composer,
    shown: ShownMessages,
    /// How many message rows the list has.
    shown_messages: usize,
    /// Whether the list ends in a row for the agent's turn.
    shown_live: bool,
}

impl Shell {
    pub fn new(
        updates: Receiver<Update>,
        requested_thread: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let idle_composer = Self::composer(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                if this
                    .update_in(cx, |this, window, cx| this.receive(update, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            state: ViewState::default(),
            chat: views::chat::ChatState::default(),
            scroller: MessageList::new(0),
            notice: None,
            busy: false,
            starting: None,
            answering: HashSet::new(),
            stopping: HashSet::new(),
            #[cfg(test)]
            recorded_calls: Vec::new(),
            client: None,
            requested_thread,
            composers: HashMap::new(),
            idle_composer,
            shown: ShownMessages::default(),
            shown_messages: 0,
            shown_live: false,
        }
    }

    fn composer(window: &mut Window, cx: &mut Context<Self>) -> Composer {
        let input = cx.new(|cx| TextInputState::new(cx).placeholder("Message this thread"));
        let on_enter = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            TextInputEvent::Submit => this.send_message(window, cx),
        });
        Composer {
            input,
            _on_enter: on_enter,
        }
    }

    /// The selected thread's message box.
    pub fn draft(&self) -> &Entity<TextInputState> {
        let selected = self.state.selected.as_ref();
        let composer = selected.and_then(|id| self.composers.get(id));
        &composer.unwrap_or(&self.idle_composer).input
    }

    /// Brings the widgets in line with the view model. Call after changing it.
    pub(crate) fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A deleted thread takes its unsent text with it.
        let threads = &self.state.threads;
        self.composers
            .retain(|id, _| threads.iter().any(|thread| &thread.id == id));
        if let Some(id) = self.state.selected.clone()
            && !self.composers.contains_key(&id)
        {
            let composer = Self::composer(window, cx);
            self.composers.insert(id, composer);
        }

        let selected = self.state.selected.as_deref();
        let change = self.shown.update(selected, &self.state.messages);
        let (had_live, live) = (self.shown_live, self.state.live_turn().is_some());
        let before = self.shown_messages;
        let after = self.state.messages.len();
        let scroller = &self.scroller;
        if let ListChange::Reset(rows) = change {
            scroller.reset(rows + usize::from(live));
        } else {
            // The turn's row stays last, after the messages.
            if had_live && !live {
                scroller.splice(before..before + 1, 0);
            }
            match change {
                ListChange::None | ListChange::Reset(_) => {}
                ListChange::Append(rows) => scroller.splice(before..before, rows),
                ListChange::Remove(index) => scroller.splice(index..index + 1, 0),
            }
            if live && !had_live {
                scroller.append(1);
            } else if live {
                scroller.remeasure_items(after..after + 1);
            }
        }
        self.shown_messages = after;
        self.shown_live = live;
        self.chat.sync(&self.state, &self.scroller, window, cx);
        cx.notify();
    }

    fn receive(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        let effect = match update {
            Update::Connected {
                client,
                settings,
                threads,
                sessions,
            } => {
                self.client = Some(client);
                self.notice = None;
                if let Some(id) = self.requested_thread.take() {
                    self.state.selected = Some(id);
                }
                self.state.replace_sessions(sessions);
                self.load_agents(window, cx);
                self.state.connected(settings, threads)
            }
            Update::Event(event) => self.state.apply(event),
            Update::Disconnected(reason) => {
                self.client = None;
                self.state.disconnected(reason);
                Effect::None
            }
        };
        self.sync(window, cx);
        self.run(effect, window, cx);
    }

    fn run(&mut self, effect: Effect, window: &mut Window, cx: &mut Context<Self>) {
        match effect {
            Effect::None => {}
            Effect::LoadMessages => self.load_messages(window, cx),
            Effect::LoadAgent(session_id) => self.load_agent(session_id, window, cx),
            Effect::Resync => self.request(
                window,
                cx,
                |client| Ok((client.threads()?, client.sessions()?)),
                |this, (threads, sessions), window, cx| {
                    this.state.replace_threads(threads);
                    this.state.replace_sessions(sessions);
                    this.load_messages(window, cx);
                    this.load_agents(window, cx);
                },
            ),
        }
    }

    /// Runs a blocking daemon call in the background and applies its result.
    fn request<T: Send + 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        call: impl FnOnce(Client) -> Result<T, ClientError> + Send + 'static,
        apply: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async move { call(client) }).await;
            // The view may have closed while the call was in flight.
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(value) => apply(this, value, window, cx),
                    Err(err) => {
                        this.busy = false;
                        this.notice = Some(err.to_string());
                    }
                }
                this.sync(window, cx);
            });
        })
        .detach();
    }

    fn load_messages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        let id = thread_id.clone();
        self.request(
            window,
            cx,
            move |client| client.messages(&id),
            move |this, messages, _, _| this.state.messages_loaded(&thread_id, messages),
        );
    }

    fn load_agent(&mut self, session_id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.request(
            window,
            cx,
            move |client| match client.agent_state(&session_id) {
                Ok(state) => Ok(Some(state)),
                // The session ended before the question arrived.
                Err(ClientError::Api { status: 404, .. }) => Ok(None),
                Err(err) => Err(err),
            },
            |this, state, _, _| {
                if let Some(state) = state {
                    this.state.agent_loaded(state);
                }
            },
        );
    }

    fn load_agents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<String> = self
            .state
            .sessions
            .iter()
            .filter(|session| session.interface == SessionInterface::Agent)
            .map(|session| session.id.clone())
            .collect();
        for id in ids {
            self.load_agent(id, window, cx);
        }
    }

    /// Starts the selected provider for the selected thread.
    #[allow(dead_code)]
    pub fn start_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kind = views::chat::provider_to_kind(self.chat.selected_provider(&self.state));
        self.start_agent_kind(kind, window, cx);
    }

    /// Starts the requested agent kind for the selected thread.
    pub fn start_agent_kind(
        &mut self,
        kind: AgentKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        if self.starting.is_some() {
            return;
        }
        #[cfg(test)]
        self.recorded_calls.push(RecordedCall::StartSession {
            thread_id: thread_id.clone(),
            agent: kind.clone(),
        });
        let Some(client) = self.client.clone() else {
            return;
        };
        self.starting = Some(thread_id.clone());
        self.notice = None;
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { client.start_session(&thread_id, kind, 0, 0) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.starting = None;
                match result {
                    Ok(session) => {
                        let id = session.id.clone();
                        this.state.add_session(session);
                        this.load_agent(id, window, cx);
                    }
                    Err(err) => this.notice = Some(err.to_string()),
                }
                this.sync(window, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Switches the selected thread's provider, asking confirmation if a turn is busy.
    pub fn request_switch_agent(
        &mut self,
        target: Provider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.chat.open_picker = None;
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        let current = self.chat.selected_provider(&self.state);
        if current == target {
            cx.notify();
            return;
        }
        if self.state.selected_agent().is_none() {
            self.chat.preferred_provider.insert(thread_id, target);
            cx.notify();
            return;
        }
        if self.state.live_turn().is_some_and(|turn| turn.busy) {
            self.chat.pending_switch = Some(views::chat::PendingSwitch { thread_id, target });
            cx.notify();
            return;
        }
        self.chat.preferred_provider.insert(thread_id, target);
        self.start_agent_kind(views::chat::provider_to_kind(target), window, cx);
    }

    pub fn confirm_switch_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.chat.pending_switch.take() else {
            return;
        };
        self.chat
            .preferred_provider
            .insert(pending.thread_id, pending.target);
        self.start_agent_kind(views::chat::provider_to_kind(pending.target), window, cx);
    }

    pub fn cancel_switch_agent(&mut self, cx: &mut Context<Self>) {
        self.chat.pending_switch = None;
        cx.notify();
    }

    /// Switches the active session's mode (e.g. supervised / auto-accept / full access / plan).
    pub fn set_agent_mode(&mut self, mode_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session_id) = self.state.selected_agent().map(|s| s.id.clone()) else {
            return;
        };
        #[cfg(test)]
        self.recorded_calls.push(RecordedCall::SetAgentMode {
            session_id: session_id.clone(),
            mode_id: mode_id.clone(),
        });
        self.notice = None;
        let target_session = session_id.clone();
        self.request(
            window,
            cx,
            move |client| client.set_agent_mode(&session_id, &mode_id),
            move |this, settings, _, _| {
                if let Some(agent) = this.state.agents.get_mut(&target_session) {
                    agent.settings = settings;
                }
            },
        );
    }

    /// Chooses a non-Plan permission mode and remembers it for restoring after Plan mode.
    pub fn choose_permission_mode(
        &mut self,
        mode_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(thread_id) = self.state.selected.clone() {
            self.chat.pre_plan_mode.insert(thread_id, mode_id.clone());
        }
        self.set_agent_mode(mode_id, window, cx);
    }

    /// Toggles Plan mode on or off, remembering and restoring the prior permission mode.
    pub fn toggle_plan_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        let Some(agent_state) = self.state.selected_agent_state() else {
            return;
        };
        let settings = &agent_state.settings;
        let Some(plan) = views::chat::composer_bar::plan_mode(&settings.modes) else {
            return;
        };
        let plan_id = plan.id.clone();
        let current_id = settings.mode.clone();
        if current_id.as_deref() == Some(plan_id.as_str()) {
            let restore = self
                .chat
                .pre_plan_mode
                .get(&thread_id)
                .filter(|id| settings.modes.iter().any(|m| &m.id == *id))
                .cloned()
                .or_else(|| {
                    settings
                        .modes
                        .iter()
                        .find(|m| m.preset == Some(ModePreset::Supervised))
                        .map(|m| m.id.clone())
                })
                .or_else(|| {
                    settings
                        .modes
                        .iter()
                        .find(|m| m.preset != Some(ModePreset::Plan))
                        .map(|m| m.id.clone())
                });
            if let Some(target) = restore {
                self.set_agent_mode(target, window, cx);
            }
        } else {
            if let Some(prev) = current_id {
                self.chat.pre_plan_mode.insert(thread_id, prev);
            }
            self.set_agent_mode(plan_id, window, cx);
        }
    }

    /// Sets a session option such as model or reasoning/thought level.
    pub fn set_agent_option(
        &mut self,
        option_id: String,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session_id) = self.state.selected_agent().map(|s| s.id.clone()) else {
            return;
        };
        #[cfg(test)]
        self.recorded_calls.push(RecordedCall::SetAgentOption {
            session_id: session_id.clone(),
            option_id: option_id.clone(),
            value: value.clone(),
        });
        self.notice = None;
        let target_session = session_id.clone();
        self.request(
            window,
            cx,
            move |client| client.set_agent_option(&session_id, &option_id, &value),
            move |this, settings, _, _| {
                if let Some(agent) = this.state.agents.get_mut(&target_session) {
                    agent.settings = settings;
                }
            },
        );
    }

    /// Starts inline editing of the selected thread's title.
    pub fn begin_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.state.selected_thread() else {
            return;
        };
        let thread_id = thread.id.clone();
        let current_title = thread.title.clone();
        let input = cx.new(|cx| TextInputState::new(cx).placeholder("Thread title"));
        input.update(cx, |state, cx| {
            state.set_value(current_title, window, cx);
            state.focus_handle(cx).focus(window, cx);
        });
        let on_submit = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            TextInputEvent::Submit => this.commit_rename(window, cx),
        });
        self.chat.renaming = Some(views::chat::RenameState {
            thread_id,
            input,
            _on_submit: on_submit,
        });
        cx.notify();
    }

    pub fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.chat.renaming.take() else {
            return;
        };
        let next = rename.input.read(cx).value().trim().to_owned();
        let unchanged = self
            .state
            .threads
            .iter()
            .find(|t| t.id == rename.thread_id)
            .is_some_and(|t| t.title == next);
        if next.is_empty() || unchanged {
            cx.notify();
            return;
        }
        self.rename_thread(rename.thread_id, next, window, cx);
    }

    pub fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        self.chat.renaming = None;
        cx.notify();
    }

    pub fn rename_thread(
        &mut self,
        thread_id: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(test)]
        self.recorded_calls.push(RecordedCall::RenameThread {
            thread_id: thread_id.clone(),
            title: title.clone(),
        });
        self.notice = None;
        self.request(
            window,
            cx,
            move |client| client.rename_thread(&thread_id, &title),
            |this, thread, _, _| {
                if let Some(existing) = this.state.threads.iter_mut().find(|t| t.id == thread.id) {
                    *existing = thread;
                }
            },
        );
        cx.notify();
    }

    /// Ends the selected thread's agent.
    pub fn stop_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.state.selected_agent().map(|s| s.id.clone()) else {
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        // Stopping takes a few seconds; one request is enough.
        if !self.stopping.insert(id.clone()) {
            return;
        }
        self.notice = None;
        cx.spawn_in(window, async move |this, cx| {
            let target = id.clone();
            let result = cx
                .background_spawn(async move { client.kill_session(&target) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.stopping.remove(&id);
                match result {
                    Ok(()) => this.state.remove_session(&id),
                    Err(err) => this.notice = Some(err.to_string()),
                }
                this.sync(window, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Abandons the reply in progress.
    pub fn cancel_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.state.selected_agent().map(|s| s.id.clone()) else {
            return;
        };
        #[cfg(test)]
        self.recorded_calls.push(RecordedCall::CancelTurn {
            session_id: id.clone(),
        });
        self.notice = None;
        self.request(
            window,
            cx,
            move |client| client.cancel_turn(&id),
            |_, (), _, _| {},
        );
    }

    pub fn answer_permission(
        &mut self,
        request_id: &str,
        choice_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.state.selected_agent().map(|s| s.id.clone()) else {
            return;
        };
        #[cfg(test)]
        self.recorded_calls.push(RecordedCall::AnswerPermission {
            session_id: session.clone(),
            request_id: request_id.to_owned(),
            choice_id: choice_id.to_owned(),
        });
        let Some(client) = self.client.clone() else {
            return;
        };
        // One answer per request, however often the buttons are pressed.
        if !self.answering.insert(request_id.to_owned()) {
            return;
        }
        self.notice = None;
        let (request, choice) = (request_id.to_owned(), choice_id.to_owned());
        cx.spawn_in(window, async move |this, cx| {
            let id = request.clone();
            let result = cx
                .background_spawn(async move { client.answer_permission(&session, &id, &choice) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.answering.remove(&request);
                if let Err(err) = result {
                    this.notice = Some(err.to_string());
                }
                this.sync(window, cx);
            });
        })
        .detach();
        self.sync(window, cx);
    }

    pub fn select_thread(&mut self, thread_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let effect = self.state.select(thread_id);
        self.sync(window, cx);
        self.run(effect, window, cx);
    }

    /// Starts a thread in the selected thread's project, else the directory the
    /// app was launched from.
    pub fn new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project = match self.state.selected_thread() {
            Some(thread) => thread.project_path.clone(),
            None => match std::env::current_dir() {
                Ok(dir) => dir.display().to_string(),
                Err(err) => {
                    self.notice = Some(format!("no working directory: {err}"));
                    return cx.notify();
                }
            },
        };
        self.request(
            window,
            cx,
            move |client| client.create_thread("", &project),
            |this, thread, window, cx| {
                let id = thread.id.clone();
                this.state.add_thread(thread);
                this.select_thread(&id, window, cx);
            },
        );
    }

    pub fn send_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.draft().clone();
        let body = input.read(cx).value().to_string();
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        if self.busy || self.client.is_none() || body.trim().is_empty() {
            return;
        }
        // Nothing is sent while the agent is starting or replying, so the text
        // stays put rather than being saved as a note by mistake.
        let replying = self.state.live_turn().is_some_and(|turn| turn.busy);
        if replying || self.starting.as_ref() == Some(&thread_id) {
            return;
        }
        let agent = self.state.selected_agent().map(|s| s.id.clone());
        self.busy = true;
        self.notice = None;
        // Cleared now, and restored below if the daemon rejects it.
        input.update(cx, |draft, cx| draft.set_value("", window, cx));
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let sent = body.clone();
            let target = thread_id.clone();
            let result = cx
                .background_spawn(async move {
                    match agent {
                        Some(session) => client.prompt(&session, &sent),
                        None => client.post_message(&target, &sent),
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(message) => this.sent(&thread_id, message, window, cx),
                    Err(err) => {
                        this.notice = Some(err.to_string());
                        // `input` belongs to the thread it was sent from, even
                        // if another one is selected by now.
                        input.update(cx, |draft, cx| {
                            if draft.value().is_empty() {
                                draft.set_value(body, window, cx);
                            }
                        });
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Shows a message this user just sent, wherever they had scrolled to.
    fn sent(
        &mut self,
        thread_id: &str,
        message: Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.add_message(message);
        self.sync(window, cx);
        if self.state.selected.as_deref() == Some(thread_id) {
            self.scroller.scroll_to_end();
            cx.notify();
        }
    }

    /// Persists the diagnostics choice through the daemon immediately.
    pub fn choose_diagnostics(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.notice = None;
        self.request(
            window,
            cx,
            move |client| client.set_telemetry(enabled),
            |this, settings, _, _| {
                this.busy = false;
                this.state.settings = Some(settings);
            },
        );
        cx.notify();
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar = views::sidebar::pane(self, cx);
        let conversation = views::conversation::pane(self, cx);
        let inspector = views::inspector::pane(self, cx);
        let prompt = self
            .state
            .needs_privacy_prompt()
            .then(|| views::privacy::modal(self, cx));
        div()
            .relative()
            .flex()
            .size_full()
            .bg(theme::color(theme::BASE))
            .text_color(theme::color(theme::TEXT))
            .child(sidebar)
            .child(conversation)
            .child(inspector)
            .children(prompt)
    }
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;
