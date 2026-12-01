//! The root view: owns the view model and sends every mutation to the daemon.

use async_channel::Receiver;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, div,
};
use naftx_protocol::client::{Client, ClientError};

use crate::backend::Update;
use crate::state::{Effect, ViewState};
use crate::{theme, views};

pub struct Shell {
    pub state: ViewState,
    pub draft: Entity<InputState>,
    /// The most recent failed action.
    pub notice: Option<String>,
    /// A message or privacy choice is on its way to the daemon.
    pub busy: bool,
    client: Option<Client>,
    requested_thread: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    pub fn new(
        updates: Receiver<Update>,
        requested_thread: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let draft = cx.new(|cx| InputState::new(window, cx).placeholder("Message this thread"));
        let on_enter = cx.subscribe_in(&draft, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.send_message(window, cx);
            }
        });
        cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                if this
                    .update(cx, |this, cx| this.receive(update, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            state: ViewState::default(),
            draft,
            notice: None,
            busy: false,
            client: None,
            requested_thread,
            _subscriptions: vec![on_enter],
        }
    }

    fn receive(&mut self, update: Update, cx: &mut Context<Self>) {
        let effect = match update {
            Update::Connected {
                client,
                settings,
                threads,
            } => {
                self.client = Some(client);
                self.notice = None;
                if let Some(id) = self.requested_thread.take() {
                    self.state.selected = Some(id);
                }
                self.state.connected(settings, threads)
            }
            Update::Event(event) => self.state.apply(event),
            Update::Disconnected(reason) => {
                self.client = None;
                self.state.disconnected(reason);
                Effect::None
            }
        };
        self.run(effect, cx);
        cx.notify();
    }

    fn run(&mut self, effect: Effect, cx: &mut Context<Self>) {
        match effect {
            Effect::None => {}
            Effect::LoadMessages => self.load_messages(cx),
            Effect::Resync => self.request(
                cx,
                |client| client.threads(),
                |this, threads, cx| {
                    this.state.replace_threads(threads);
                    this.load_messages(cx);
                },
            ),
        }
    }

    /// Runs a blocking daemon call in the background and applies its result.
    fn request<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        call: impl FnOnce(Client) -> Result<T, ClientError> + Send + 'static,
        apply: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { call(client) }).await;
            // The view may have closed while the call was in flight.
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(value) => apply(this, value, cx),
                    Err(err) => {
                        this.busy = false;
                        this.notice = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_messages(&mut self, cx: &mut Context<Self>) {
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        let id = thread_id.clone();
        self.request(
            cx,
            move |client| client.messages(&id),
            move |this, messages, _| this.state.messages_loaded(&thread_id, messages),
        );
    }

    pub fn select_thread(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        let effect = self.state.select(thread_id);
        self.run(effect, cx);
        cx.notify();
    }

    /// Starts a thread in the selected thread's project, else the directory the
    /// app was launched from.
    pub fn new_thread(&mut self, cx: &mut Context<Self>) {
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
            cx,
            move |client| client.create_thread("", &project),
            |this, thread, cx| {
                let id = thread.id.clone();
                this.state.add_thread(thread);
                this.select_thread(&id, cx);
            },
        );
    }

    pub fn send_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let body = self.draft.read(cx).value().to_string();
        let Some(thread_id) = self.state.selected.clone() else {
            return;
        };
        if self.busy || self.client.is_none() || body.trim().is_empty() {
            return;
        }
        self.busy = true;
        self.notice = None;
        // Cleared now, and restored below if the daemon rejects it.
        self.draft
            .update(cx, |draft, cx| draft.set_value("", window, cx));
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let sent = body.clone();
            let result = cx
                .background_spawn(async move { client.post_message(&thread_id, &sent) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(message) => this.state.add_message(message),
                    Err(err) => {
                        this.notice = Some(err.to_string());
                        this.draft.update(cx, |draft, cx| {
                            if draft.value().is_empty() {
                                draft.set_value(body, window, cx);
                            }
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Persists the diagnostics choice through the daemon immediately.
    pub fn choose_diagnostics(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.notice = None;
        self.request(
            cx,
            move |client| client.set_telemetry(enabled),
            |this, settings, _| {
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
