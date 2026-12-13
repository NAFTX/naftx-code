//! The root view: owns the view model and sends every mutation to the daemon.

use std::collections::{HashMap, HashSet};

use async_channel::Receiver;
use gpui::{
    AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, Window, div,
};
use naftx_protocol::client::{Client, ClientError};
use naftx_protocol::{
    AgentKind, Message, ProjectInspection, ProjectUntrustedError, SessionInterface,
};

use crate::backend::Update;
use crate::keymap::{FocusNext, FocusPrev, ToggleDiffPanel, ToggleSidebar, ToggleTerminalDrawer};
use crate::state::{Effect, ListChange, ShownMessages, ViewState};
use crate::ui::list::MessageList;
use crate::ui::text_input::{TextInputEvent, TextInputState};
use crate::{theme, views};

/// What was blocked by an untrusted project and should be retried after trusting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingStart {
    Agent { thread_id: String },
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

pub struct Shell {
    pub state: ViewState,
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
            scroller,
            notice: None,
            busy: false,
            starting: None,
            answering: HashSet::new(),
            stopping: HashSet::new(),
            confirm_delete_thread: None,
            deleting: HashSet::new(),
            project_menu: None,
            trust_prompt: None,
            sidebar_open: true,
            diff_open: false,
            terminal_open: false,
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
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                self.state.replace_sessions(sessions);
                self.state.replace_trusted_projects(trusted_projects);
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

    /// Starts Claude for the selected thread.
    pub fn start_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        self.start_agent_for(thread_id, window, cx);
    }

    pub fn start_agent_for(
        &mut self,
        thread_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.starting.is_some() {
            return;
        }
        self.starting = Some(thread_id.clone());
        self.notice = None;
        let retry_thread = thread_id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    client.start_session(&thread_id, AgentKind::Claude, 0, 0)
                })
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
                        PendingStart::Agent { thread_id } => {
                            this.start_agent_for(thread_id, window, cx)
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
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.diff_open = !self.diff_open;
        cx.notify();
    }

    pub fn toggle_terminal_drawer(
        &mut self,
        _: &ToggleTerminalDrawer,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_open = !self.terminal_open;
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
        let inspector = self.diff_open.then(|| views::inspector::pane(self, cx));
        let prompt = self
            .state
            .needs_privacy_prompt()
            .then(|| views::privacy::modal(self, cx));
        let trust = self
            .trust_prompt
            .as_ref()
            .map(|prompt| views::trust::modal(prompt, self.notice.as_deref(), cx));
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
            .child(conversation)
            .children(inspector)
            .children(trust)
            .children(prompt)
    }
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;
