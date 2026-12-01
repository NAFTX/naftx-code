//! The root view: owns the view model and sends every mutation to the daemon.

use std::collections::HashMap;

use async_channel::Receiver;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::message_scroller::MessageScrollerState;
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, div,
};
use naftx_protocol::Message;
use naftx_protocol::client::{Client, ClientError};

use crate::backend::Update;
use crate::state::{Effect, ListChange, ShownMessages, ViewState};
use crate::{theme, views};

/// A message box. Each thread has its own, so that unsent text, the cursor and
/// undo history stay with the thread they were typed in.
struct Composer {
    input: Entity<InputState>,
    _on_enter: Subscription,
}

pub struct Shell {
    pub state: ViewState,
    /// Scroll position of the message list. It follows new messages unless the
    /// reader has scrolled up.
    pub scroller: Entity<MessageScrollerState>,
    /// The most recent failed action.
    pub notice: Option<String>,
    /// A message or privacy choice is on its way to the daemon.
    pub busy: bool,
    client: Option<Client>,
    requested_thread: Option<String>,
    /// By thread id.
    composers: HashMap<String, Composer>,
    /// Shown, disabled, while no thread is selected.
    idle_composer: Composer,
    shown: ShownMessages,
}

impl Shell {
    pub fn new(
        updates: Receiver<Update>,
        requested_thread: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let idle_composer = Self::composer(window, cx);
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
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
            client: None,
            requested_thread,
            composers: HashMap::new(),
            idle_composer,
            shown: ShownMessages::default(),
        }
    }

    fn composer(window: &mut Window, cx: &mut Context<Self>) -> Composer {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Message this thread"));
        let on_enter = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.send_message(window, cx);
            }
        });
        Composer {
            input,
            _on_enter: on_enter,
        }
    }

    /// The selected thread's message box.
    pub fn draft(&self) -> &Entity<InputState> {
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
        self.scroller.update(cx, |scroller, cx| match change {
            ListChange::None => {}
            ListChange::Reset(rows) => scroller.reset(rows, cx),
            ListChange::Append(rows) => {
                scroller.append(rows, cx);
            }
            ListChange::Remove(index) => {
                scroller.splice(index..index + 1, 0, cx);
            }
        });
        cx.notify();
    }

    fn receive(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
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
        self.sync(window, cx);
        self.run(effect, window, cx);
    }

    fn run(&mut self, effect: Effect, window: &mut Window, cx: &mut Context<Self>) {
        match effect {
            Effect::None => {}
            Effect::LoadMessages => self.load_messages(window, cx),
            Effect::Resync => self.request(
                window,
                cx,
                |client| client.threads(),
                |this, threads, window, cx| {
                    this.state.replace_threads(threads);
                    this.load_messages(window, cx);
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
                .background_spawn(async move { client.post_message(&target, &sent) })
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
            self.scroller
                .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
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
