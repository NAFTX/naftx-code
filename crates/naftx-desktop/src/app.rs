//! The root view: owns the view model and sends every mutation to the daemon.

use std::collections::{HashMap, HashSet};

use async_channel::{Receiver, Sender};
use gpui::{
    AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Subscription, Window, div,
};
use naftx_protocol::client::{Client, ClientError};
use naftx_protocol::{
    AgentKind, DiffTarget, Message, ModePreset, ProjectInspection, ProjectUntrustedError, Provider,
    ServerEvent, Session, SessionInterface,
};
use naftx_terminal_view::{TerminalEvent, TerminalView};

use crate::backend::Update;
use crate::keymap::{FocusNext, FocusPrev, ToggleDiffPanel, ToggleSidebar, ToggleTerminalDrawer};
use crate::state::{Effect, ListChange, ShownMessages, ViewState};
use crate::ui::list::MessageList;
use crate::ui::text_input::{TextInputEvent, TextInputState};
use crate::{theme, views};

/// What was blocked by an untrusted project and should be retried after trusting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingStart {
    Agent { thread_id: String, kind: AgentKind },
    Terminal { thread_id: String },
}

enum TerminalCmd {
    Input(String),
    Resize { cols: u16, rows: u16 },
}

/// One live terminal tab in the bottom drawer. Kept alive even when hidden.
pub struct TerminalTab {
    pub session_id: String,
    pub thread_id: String,
    pub default_title: String,
    pub title: Option<String>,
    pub view: Entity<TerminalView>,
    pub exited: bool,
    tx: Sender<TerminalCmd>,
    _subscription: Subscription,
}

/// Active modal asking the user to trust a project before starting a session.
pub struct TrustPrompt {
    pub project_path: String,
    pub inspection: ProjectInspection,
    pub retry: PendingStart,
    pub cancel_focus: FocusHandle,
    pub trusting: bool,
}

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
    /// Thread awaiting delete confirmation in the sidebar.
    pub confirm_delete_thread: Option<String>,
    /// Threads currently being deleted.
    pub deleting: HashSet<String>,
    /// Project path whose sidebar context menu is open.
    pub project_menu: Option<String>,
    /// Active project trust modal, shown on 403 `project_untrusted`.
    pub trust_prompt: Option<TrustPrompt>,
    /// Panel visibility toggles (`mod+B`, `mod+D`, `mod+J`).
    pub sidebar_open: bool,
    pub diff_open: bool,
    pub terminal_open: bool,
    /// Right diff panel state and git controls.
    pub diff: views::diff::DiffPanelState,
    /// Terminal tabs by session id, kept alive when the drawer is hidden.
    pub terminals: HashMap<String, TerminalTab>,
    /// Preserves creation order of terminal tabs.
    terminal_order: Vec<String>,
    /// Selected terminal session id per thread.
    active_terminal: HashMap<String, String>,
    /// A new terminal session is currently being created.
    pub starting_terminal: bool,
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
    root_focus: FocusHandle,
}

impl Shell {
    pub fn new(
        updates: Receiver<Update>,
        requested_thread: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let idle_composer = Self::composer(window, cx);
        let scroller = MessageList::new(0);
        let handle = cx.entity().downgrade();
        scroller.set_scroll_handler(move |_, _, cx| {
            let _ = handle.update(cx, |_, cx| cx.notify());
        });
        let root_focus = cx.focus_handle();
        window.focus(&root_focus, cx);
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
            scroller,
            notice: None,
            busy: false,
            starting: None,
            answering: HashSet::new(),
            stopping: HashSet::new(),
            #[cfg(test)]
            recorded_calls: Vec::new(),
            confirm_delete_thread: None,
            deleting: HashSet::new(),
            project_menu: None,
            trust_prompt: None,
            sidebar_open: true,
            diff_open: false,
            terminal_open: false,
            diff: views::diff::DiffPanelState::new(cx),
            terminals: HashMap::new(),
            terminal_order: Vec::new(),
            active_terminal: HashMap::new(),
            starting_terminal: false,
            client: None,
            requested_thread,
            composers: HashMap::new(),
            idle_composer,
            shown: ShownMessages::default(),
            shown_messages: 0,
            shown_live: false,
            root_focus,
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
        self.active_terminal
            .retain(|id, _| threads.iter().any(|thread| &thread.id == id));
        self.terminals
            .retain(|_, tab| threads.iter().any(|thread| thread.id == tab.thread_id));
        self.terminal_order
            .retain(|id| self.terminals.contains_key(id));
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
        let thread_changed = self.diff.thread_id != self.state.selected;
        if thread_changed {
            self.diff.reset_for_thread(self.state.selected.clone());
            if self.diff_open {
                self.refresh_diff(window, cx);
            }
        }
        cx.notify();
    }

    fn receive(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        let effect = match update {
            Update::Connected {
                client,
                settings,
                threads,
                sessions,
                trusted_projects,
            } => {
                self.client = Some(client);
                self.notice = None;
                if let Some(id) = self.requested_thread.take() {
                    self.state.selected = Some(id);
                }
                for session in &sessions {
                    if session.interface == SessionInterface::Terminal {
                        self.ensure_terminal_tab(session, window, cx);
                    }
                }
                self.state.replace_sessions(sessions);
                self.state.replace_trusted_projects(trusted_projects);
                self.load_agents(window, cx);
                self.state.connected(settings, threads)
            }
            Update::Event(event) => self.handle_event(event, window, cx),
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
        self.start_agent_for(thread_id, kind, window, cx);
    }

    /// Starts `kind` for a thread. Retried with the same kind after the
    /// project is trusted.
    pub fn start_agent_for(
        &mut self,
        thread_id: String,
        kind: AgentKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let retry_thread = thread_id.clone();
        let retry_kind = kind.clone();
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
                    Err(err) => this.handle_start_error(
                        err,
                        PendingStart::Agent {
                            thread_id: retry_thread,
                            kind: retry_kind,
                        },
                        window,
                        cx,
                    ),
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

    pub fn handle_start_error(
        &mut self,
        err: ClientError,
        retry: PendingStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(untrusted) = err.project_untrusted() {
            self.open_trust_prompt(untrusted.clone(), retry, window, cx);
        } else {
            self.notice = Some(err.to_string());
        }
    }

    pub fn open_trust_prompt(
        &mut self,
        untrusted: ProjectUntrustedError,
        retry: PendingStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cancel_focus = cx.focus_handle().tab_stop(true);
        window.focus(&cancel_focus, cx);
        self.notice = None;
        self.trust_prompt = Some(TrustPrompt {
            project_path: untrusted.project_path,
            inspection: untrusted.inspection,
            retry,
            cancel_focus,
            trusting: false,
        });
        cx.notify();
    }

    pub fn dismiss_trust_prompt(&mut self, cx: &mut Context<Self>) {
        self.trust_prompt = None;
        cx.notify();
    }

    pub fn confirm_trust_and_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.trust_prompt.as_mut() else {
            return;
        };
        if prompt.trusting {
            return;
        }
        let project_path = prompt.project_path.clone();
        let retry = prompt.retry.clone();
        let Some(client) = self.client.clone() else {
            prompt.trusting = true;
            cx.notify();
            return;
        };
        prompt.trusting = true;
        self.notice = None;
        cx.spawn_in(window, async move |this, cx| {
            let path = project_path.clone();
            let result = cx
                .background_spawn(async move { client.trust_project(&path) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(trusted) => {
                    this.state.trusted_projects.insert(trusted.project_path);
                    this.trust_prompt = None;
                    match retry {
                        PendingStart::Agent { thread_id, kind } => {
                            this.start_agent_for(thread_id, kind, window, cx)
                        }
                        PendingStart::Terminal { thread_id } => {
                            this.open_terminal_tab_for(thread_id, window, cx)
                        }
                    }
                }
                Err(err) => {
                    if let Some(prompt) = this.trust_prompt.as_mut() {
                        prompt.trusting = false;
                    }
                    this.notice = Some(err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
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
        self.new_thread_in(project, window, cx);
    }

    /// Starts a thread in a specific project directory.
    pub fn new_thread_in(&mut self, project: String, window: &mut Window, cx: &mut Context<Self>) {
        self.project_menu = None;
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

    pub fn request_delete_thread(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        self.confirm_delete_thread = Some(thread_id.to_owned());
        cx.notify();
    }

    pub fn cancel_delete_thread(&mut self, cx: &mut Context<Self>) {
        self.confirm_delete_thread = None;
        cx.notify();
    }

    pub fn confirm_delete_thread_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.confirm_delete_thread.take() else {
            return;
        };
        let Some(client) = self.client.clone() else {
            cx.notify();
            return;
        };
        if !self.deleting.insert(thread_id.clone()) {
            return;
        }
        self.notice = None;
        cx.spawn_in(window, async move |this, cx| {
            let target = thread_id.clone();
            let result = cx
                .background_spawn(async move { client.delete_thread(&target) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.deleting.remove(&thread_id);
                match result {
                    Ok(deletion) => {
                        let effect = this.state.apply(naftx_protocol::ServerEvent::ThreadDeleted {
                            thread_id: deletion.thread_id,
                        });
                        if let Some(worktree) = deletion.worktree_retained {
                            this.notice = Some(format!(
                                "Thread deleted; worktree retained with uncommitted changes at {worktree}"
                            ));
                        }
                        this.sync(window, cx);
                        this.run(effect, window, cx);
                    }
                    Err(err) => {
                        this.notice = Some(err.to_string());
                        this.sync(window, cx);
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub fn toggle_project_menu(&mut self, project_path: &str, cx: &mut Context<Self>) {
        if self.project_menu.as_deref() == Some(project_path) {
            self.project_menu = None;
        } else {
            self.project_menu = Some(project_path.to_owned());
        }
        cx.notify();
    }

    pub fn revoke_project_trust(
        &mut self,
        project_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_menu = None;
        self.notice = None;
        let path = project_path.clone();
        self.request(
            window,
            cx,
            move |client| client.revoke_project_trust(&path),
            move |this, (), _, _| {
                this.state.trusted_projects.remove(&project_path);
            },
        );
        cx.notify();
    }

    pub fn toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        cx.notify();
    }

    pub fn toggle_diff_panel(
        &mut self,
        _: &ToggleDiffPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.diff_open = !self.diff_open;
        if self.diff_open {
            self.diff.reset_for_thread(self.state.selected.clone());
            self.refresh_diff(window, cx);
        }
        cx.notify();
    }

    pub fn refresh_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        self.diff.error = None;
        self.fetch_diff_target(window, cx);
        let Some(client) = self.client.clone() else {
            return;
        };
        let target_thread = thread_id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let tid = target_thread.clone();
            let result = cx
                .background_spawn(async move {
                    let status = client.git_status(&tid)?;
                    let turns = client.turns(&tid).unwrap_or_default();
                    let commits = client.commits(&tid).unwrap_or_default();
                    let pr = client.pull_request(&tid).ok().flatten();
                    Ok::<_, ClientError>((status, turns, commits, pr))
                })
                .await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.state.selected.as_deref() != Some(thread_id.as_str()) {
                    return;
                }
                match result {
                    Ok((status, turns, commits, pr)) => {
                        this.diff.status = Some(status);
                        this.diff.turns = turns;
                        this.diff.commits = commits;
                        this.diff.pull_request = pr;
                    }
                    Err(err) => {
                        this.diff.error = Some(views::diff::GitApiError::from_client_error(&err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn select_diff_target(
        &mut self,
        target: DiffTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.diff.target = target;
        self.diff.selected_file = None;
        self.diff.confirm_revert_turn = None;
        self.diff.error = None;
        self.fetch_diff_target(window, cx);
        cx.notify();
    }

    pub fn fetch_diff_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        let target = self.diff.target.clone();
        self.diff.fetch_seq = self.diff.fetch_seq.wrapping_add(1);
        let seq = self.diff.fetch_seq;
        self.diff.loading = true;
        self.diff.file_summary = None;
        self.diff.full_diff = None;
        #[cfg(test)]
        {
            self.diff
                .requested_targets
                .push((thread_id.clone(), target.clone(), true));
            self.diff
                .requested_targets
                .push((thread_id.clone(), target.clone(), false));
        }
        let Some(client) = self.client.clone() else {
            self.diff.loading = false;
            return;
        };

        // Phase 1: fast file list with +/- counts (`files_only = true`).
        let client_files = client.clone();
        let tid_files = thread_id.clone();
        let target_files = target.clone();
        cx.spawn_in(window, async move |this, cx| {
            let summary = cx
                .background_spawn(async move { client_files.diff(&tid_files, &target_files, true) })
                .await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.diff.fetch_seq != seq {
                    return;
                }
                match summary {
                    Ok(diff) => this.diff.file_summary = Some(diff),
                    Err(err) => {
                        this.diff.error = Some(views::diff::GitApiError::from_client_error(&err));
                        this.diff.loading = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();

        // Phase 2: full diff with hunks (`files_only = false`).
        cx.spawn_in(window, async move |this, cx| {
            let full = cx
                .background_spawn(async move { client.diff(&thread_id, &target, false) })
                .await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.diff.fetch_seq != seq {
                    return;
                }
                this.diff.loading = false;
                match full {
                    Ok(diff) => this.diff.full_diff = Some(diff),
                    Err(err) => {
                        this.diff.error = Some(views::diff::GitApiError::from_client_error(&err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn git_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        let message = self.diff.commit_input.read(cx).value().trim().to_owned();
        if message.is_empty() || self.diff.committing {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.diff.committing = true;
        self.diff.error = None;
        self.diff.push_note = None;
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { client.commit(&thread_id, &message) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.diff.committing = false;
                match result {
                    Ok(_) => {
                        this.diff
                            .commit_input
                            .update(cx, |input, cx| input.clear_for_send(window, cx));
                        this.diff.commit_open = false;
                        this.refresh_diff(window, cx);
                    }
                    Err(err) => {
                        this.diff.error = Some(views::diff::GitApiError::from_client_error(&err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn git_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        if self.diff.pushing {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.diff.pushing = true;
        self.diff.error = None;
        self.diff.push_note = None;
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { client.push(&thread_id) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.diff.pushing = false;
                match result {
                    Ok(pushed) => {
                        this.diff.push_note =
                            Some(format!("Pushed {} to {}", pushed.branch, pushed.remote));
                        this.refresh_diff(window, cx);
                    }
                    Err(err) => {
                        this.diff.error = Some(views::diff::GitApiError::from_client_error(&err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn git_create_pr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        let title = self.diff.pr_title_input.read(cx).value().trim().to_owned();
        let body = self.diff.pr_body_input.read(cx).value().to_owned();
        if title.is_empty() || self.diff.creating_pr {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.diff.creating_pr = true;
        self.diff.error = None;
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(
                    async move { client.create_pull_request(&thread_id, &title, &body) },
                )
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.diff.creating_pr = false;
                match result {
                    Ok(pr) => {
                        this.diff.pull_request = Some(pr);
                        this.diff
                            .pr_title_input
                            .update(cx, |input, cx| input.clear_for_send(window, cx));
                        this.diff
                            .pr_body_input
                            .update(cx, |input, cx| input.clear_for_send(window, cx));
                        this.diff.pr_open = false;
                    }
                    Err(err) => {
                        this.diff.error = Some(views::diff::GitApiError::from_client_error(&err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn request_revert_turn(&mut self, turn: u32, cx: &mut Context<Self>) {
        let busy = self
            .state
            .selected
            .as_deref()
            .is_some_and(|id| self.state.agent_busy(id));
        if busy || self.diff.reverting {
            return;
        }
        self.diff.confirm_revert_turn = Some(turn);
        cx.notify();
    }

    pub fn cancel_revert_turn(&mut self, cx: &mut Context<Self>) {
        self.diff.confirm_revert_turn = None;
        cx.notify();
    }

    pub fn confirm_revert_turn_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(turn) = self.diff.confirm_revert_turn.take() else {
            return;
        };
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        if self.state.agent_busy(&thread_id) || self.diff.reverting {
            cx.notify();
            return;
        }
        let Some(client) = self.client.clone() else {
            cx.notify();
            return;
        };
        self.diff.reverting = true;
        self.diff.error = None;
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { client.revert_turn(&thread_id, turn) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.diff.reverting = false;
                match result {
                    Ok(status) => {
                        this.diff.status = Some(status);
                        this.refresh_diff(window, cx);
                    }
                    Err(err) => {
                        this.diff.error = Some(views::diff::GitApiError::from_client_error(&err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn toggle_terminal_drawer(
        &mut self,
        _: &ToggleTerminalDrawer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_open = !self.terminal_open;
        if self.terminal_open {
            let thread_id = self.state.selected.clone();
            if let Some(active) = self.active_terminal_id(thread_id.as_deref())
                && let Some(tab) = self.terminals.get(active)
            {
                let handle = tab.view.focus_handle(cx);
                window.focus(&handle, cx);
            } else if let Some(thread_id) = thread_id
                && self.client.is_some()
            {
                self.open_terminal_tab_for(thread_id, window, cx);
            }
        } else {
            // Return focus to the workspace when hiding the terminal so shortcuts keep working.
            window.focus(&self.root_focus, cx);
        }
        cx.notify();
    }

    fn handle_event(
        &mut self,
        event: ServerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Effect {
        match &event {
            ServerEvent::SessionStarted { session }
                if session.interface == SessionInterface::Terminal =>
            {
                self.ensure_terminal_tab(session, window, cx);
            }
            ServerEvent::SessionOutput { session_id, data } => {
                if let Some(tab) = self.terminals.get(session_id) {
                    let bytes = data.as_bytes();
                    tab.view.update(cx, |view, _| view.feed(bytes));
                }
            }
            ServerEvent::SessionExited { session_id, .. } => {
                if let Some(tab) = self.terminals.get_mut(session_id) {
                    tab.exited = true;
                }
            }
            ServerEvent::GitChanged { thread_id } => {
                if self.state.selected.as_deref() == Some(thread_id.as_str()) && self.diff_open {
                    self.refresh_diff(window, cx);
                }
            }
            ServerEvent::GitCheckpoint { checkpoint }
                if self.state.selected.as_deref() == Some(checkpoint.thread_id.as_str()) =>
            {
                let turn = checkpoint.turn;
                self.diff.upsert_checkpoint(checkpoint.clone());
                let viewing_turn = matches!(
                    self.diff.target,
                    DiffTarget::LatestTurn | DiffTarget::Turn { .. }
                ) && (self.diff.target == DiffTarget::LatestTurn
                    || self.diff.target == DiffTarget::Turn { turn });
                if self.diff_open && viewing_turn {
                    self.fetch_diff_target(window, cx);
                }
            }
            _ => {}
        }
        self.state.apply(event)
    }

    pub fn ensure_terminal_tab(
        &mut self,
        session: &Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.terminals.contains_key(&session.id) {
            return;
        }
        let view = cx.new(|cx| TerminalView::new(window, cx));
        let (tx, rx) = async_channel::unbounded::<TerminalCmd>();
        let session_id = session.id.clone();
        let client = self.client.clone();
        cx.background_spawn(async move {
            while let Ok(cmd) = rx.recv().await {
                let Some(client) = client.as_ref() else {
                    continue;
                };
                match cmd {
                    TerminalCmd::Input(data) => {
                        let _ = client.send_input(&session_id, &data);
                    }
                    TerminalCmd::Resize { cols, rows } => {
                        let _ = client.resize_session(&session_id, rows, cols);
                    }
                }
            }
        })
        .detach();

        let sub_id = session.id.clone();
        let subscription = cx.subscribe(&view, move |this, _, event, cx| match event {
            TerminalEvent::Input(bytes) => {
                if let Some(tab) = this.terminals.get(&sub_id) {
                    let data = String::from_utf8_lossy(bytes).into_owned();
                    let _ = tab.tx.try_send(TerminalCmd::Input(data));
                }
            }
            TerminalEvent::Resize { cols, rows } => {
                if let Some(tab) = this.terminals.get(&sub_id) {
                    let _ = tab.tx.try_send(TerminalCmd::Resize {
                        cols: *cols,
                        rows: *rows,
                    });
                }
            }
            TerminalEvent::Title(title) => {
                if let Some(tab) = this.terminals.get_mut(&sub_id) {
                    tab.title.clone_from(title);
                    cx.notify();
                }
            }
            TerminalEvent::Bell => {}
        });

        let default_title = std::path::Path::new(&session.program)
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("shell")
            .to_owned();

        let tab = TerminalTab {
            session_id: session.id.clone(),
            thread_id: session.thread_id.clone(),
            default_title,
            title: None,
            view,
            exited: false,
            tx,
            _subscription: subscription,
        };
        self.terminal_order.push(session.id.clone());
        self.terminals.insert(session.id.clone(), tab);
        self.active_terminal
            .entry(session.thread_id.clone())
            .or_insert_with(|| session.id.clone());
    }

    pub fn thread_terminals(&self, thread_id: Option<&str>) -> Vec<&TerminalTab> {
        let Some(thread_id) = thread_id else {
            return Vec::new();
        };
        self.terminal_order
            .iter()
            .filter_map(|id| self.terminals.get(id))
            .filter(|tab| tab.thread_id == thread_id)
            .collect()
    }

    pub fn active_terminal_id(&self, thread_id: Option<&str>) -> Option<&str> {
        let thread_id = thread_id?;
        if let Some(id) = self.active_terminal.get(thread_id)
            && self
                .terminals
                .get(id)
                .is_some_and(|tab| tab.thread_id == thread_id)
        {
            return Some(id.as_str());
        }
        self.terminal_order
            .iter()
            .find(|id| {
                self.terminals
                    .get(*id)
                    .is_some_and(|tab| tab.thread_id == thread_id)
            })
            .map(String::as_str)
    }

    pub fn select_terminal_tab(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.terminals.get(session_id) {
            self.active_terminal
                .insert(tab.thread_id.clone(), session_id.to_owned());
            let handle = tab.view.focus_handle(cx);
            window.focus(&handle, cx);
            cx.notify();
        }
    }

    pub fn open_terminal_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        self.open_terminal_tab_for(thread_id, window, cx);
    }

    pub fn open_terminal_tab_for(
        &mut self,
        thread_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.starting_terminal {
            return;
        }
        let (program, args) = views::terminal_drawer::default_shell();
        self.starting_terminal = true;
        self.notice = None;
        let retry_thread = thread_id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    client.start_session(&thread_id, AgentKind::Custom { program, args }, 24, 80)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.starting_terminal = false;
                match result {
                    Ok(session) => {
                        let id = session.id.clone();
                        let tid = session.thread_id.clone();
                        this.ensure_terminal_tab(&session, window, cx);
                        this.state.add_session(session);
                        this.active_terminal.insert(tid, id.clone());
                        this.terminal_open = true;
                        if let Some(tab) = this.terminals.get(&id) {
                            let handle = tab.view.focus_handle(cx);
                            window.focus(&handle, cx);
                        }
                    }
                    Err(err) => this.handle_start_error(
                        err,
                        PendingStart::Terminal {
                            thread_id: retry_thread,
                        },
                        window,
                        cx,
                    ),
                }
                this.sync(window, cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub fn close_terminal_tab(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let removed = self.terminals.remove(session_id);
        self.terminal_order.retain(|id| id != session_id);
        if let Some(tab) = removed {
            if self.active_terminal.get(&tab.thread_id).map(String::as_str) == Some(session_id) {
                self.active_terminal.remove(&tab.thread_id);
                if let Some(next) = self
                    .active_terminal_id(Some(&tab.thread_id))
                    .map(str::to_owned)
                {
                    self.active_terminal.insert(tab.thread_id.clone(), next);
                }
            }
            if !tab.exited
                && let Some(client) = self.client.clone()
            {
                let id = session_id.to_owned();
                cx.spawn_in(window, async move |this, cx| {
                    let target = id.clone();
                    let result = cx
                        .background_spawn(async move { client.kill_session(&target) })
                        .await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.state.remove_session(&id);
                        if let Err(err) = result {
                            this.notice = Some(err.to_string());
                        }
                        this.sync(window, cx);
                    });
                })
                .detach();
            } else {
                self.state.remove_session(session_id);
            }
        }
        cx.notify();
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
        // Cleared now without adding an undo step, and restored below if the
        // daemon rejects it.
        input.update(cx, |draft, cx| draft.clear_for_send(window, cx));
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
        let sidebar = self.sidebar_open.then(|| views::sidebar::pane(self, cx));
        let conversation = views::conversation::pane(self, cx);
        let drawer = self
            .terminal_open
            .then(|| views::terminal_drawer::pane(self, cx));
        let diff_panel = self.diff_open.then(|| views::diff::pane(self, cx));
        let prompt = self
            .state
            .needs_privacy_prompt()
            .then(|| views::privacy::modal(self, cx));
        let trust = self
            .trust_prompt
            .as_ref()
            .map(|prompt| views::trust::modal(prompt, self.notice.as_deref(), cx));
        let center = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(conversation)
            .children(drawer);
        div()
            .relative()
            .flex()
            .size_full()
            .key_context("Workspace")
            .track_focus(&self.root_focus)
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::toggle_diff_panel))
            .on_action(cx.listener(Self::toggle_terminal_drawer))
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrev, window, cx| window.focus_prev(cx))
            .bg(theme::color(theme::BASE))
            .text_color(theme::color(theme::TEXT))
            .children(sidebar)
            .child(center)
            .children(diff_panel)
            .children(trust)
            .children(prompt)
    }
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;
