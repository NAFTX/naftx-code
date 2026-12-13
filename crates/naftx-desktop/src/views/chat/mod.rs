//! Chat pane state, markdown/diff caches, and sub-views.

pub mod approval;
pub mod composer_bar;
pub mod header;
pub mod message;
pub mod plan;
#[cfg(test)]
mod tests;
pub mod tool_card;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Context, Entity, FocusHandle, Subscription, Task, Window};
use naftx_protocol::{AgentKind, AgentState, Provider, Role, Session, ToolContent};
use naftx_widgets::{DiffView, MarkdownView, OpenUrl, Theme};

use crate::app::Shell;
use crate::state::ViewState;
use crate::ui::list::MessageList;
use crate::ui::text_input::TextInputState;

/// Which composer bar dropdown is currently open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenPicker {
    Agent,
    Model,
    ThoughtLevel,
    Mode,
}

/// Pending confirmation to switch agents while a turn is busy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSwitch {
    pub thread_id: String,
    pub target: Provider,
}

/// Active inline rename state for the chat header.
pub struct RenameState {
    pub thread_id: String,
    pub input: Entity<TextInputState>,
    pub _on_submit: Subscription,
}

struct CachedMarkdown {
    view: Entity<MarkdownView>,
    _open_url: Subscription,
}

struct CachedDiff {
    path: String,
    old_text: Option<String>,
    new_text: String,
    view: Entity<DiffView>,
    rows: usize,
}

/// UI state owned by the conversation pane, kept separate from [`Shell`] core
/// fields to keep `app.rs` compact.
#[derive(Default)]
pub struct ChatState {
    /// Cached `MarkdownView` per persisted agent message id.
    message_views: HashMap<String, CachedMarkdown>,
    /// Cached streaming `MarkdownView` for the selected live turn.
    live_session: Option<String>,
    live_view: Option<CachedMarkdown>,
    /// Whether the live turn's "Thinking" section is expanded.
    pub thought_expanded: bool,
    /// Caller-owned expand state per tool call id.
    tool_expanded: HashMap<String, bool>,
    /// Cached `DiffView` per `(tool_id, content_index)`.
    tool_diffs: HashMap<(String, usize), CachedDiff>,
    /// Cached `MarkdownView` per `(tool_id, content_index)` for text tool output.
    tool_texts: HashMap<(String, usize), CachedMarkdown>,
    /// Focus handles for keyboard-accessible approval buttons.
    approval_focus: HashMap<(String, String), FocusHandle>,
    /// Start instant of each busy session's current turn, for elapsed time.
    turn_started_at: HashMap<String, Instant>,
    /// Background 1-second tick while the selected thread's agent is busy.
    timer_task: Option<Task<()>>,
    /// Per-thread selected provider before a session is started.
    pub preferred_provider: HashMap<String, Provider>,
    /// Pending busy-turn agent switch confirmation.
    pub pending_switch: Option<PendingSwitch>,
    /// Currently open composer picker dropdown.
    pub open_picker: Option<OpenPicker>,
    /// Remembered non-Plan mode id per thread, restored when Plan is turned off.
    pub pre_plan_mode: HashMap<String, String>,
    /// Inline thread title rename state.
    pub renaming: Option<RenameState>,
}

impl ChatState {
    /// Opens a link in the system browser only for safe HTTP(S) URLs.
    pub fn open_external_url(url: &str, cx: &mut App) {
        if url.starts_with("http://") || url.starts_with("https://") {
            cx.open_url(url);
        }
    }

    pub fn message_view(&self, message_id: &str) -> Option<&Entity<MarkdownView>> {
        self.message_views.get(message_id).map(|c| &c.view)
    }

    pub fn live_view(&self) -> Option<&Entity<MarkdownView>> {
        self.live_view.as_ref().map(|c| &c.view)
    }

    pub fn is_tool_expanded(&self, tool_id: &str) -> bool {
        self.tool_expanded.get(tool_id).copied().unwrap_or(false)
    }

    pub fn toggle_tool(&mut self, tool_id: &str) {
        let entry = self
            .tool_expanded
            .entry(tool_id.to_owned())
            .or_insert(false);
        *entry = !*entry;
    }

    pub fn tool_diff_view(
        &self,
        tool_id: &str,
        index: usize,
    ) -> Option<(&Entity<DiffView>, usize)> {
        self.tool_diffs
            .get(&(tool_id.to_owned(), index))
            .map(|cached| (&cached.view, cached.rows))
    }

    pub fn tool_text_view(&self, tool_id: &str, index: usize) -> Option<&Entity<MarkdownView>> {
        self.tool_texts
            .get(&(tool_id.to_owned(), index))
            .map(|cached| &cached.view)
    }

    pub fn approval_focus(&self, request_id: &str, choice_id: &str) -> Option<FocusHandle> {
        self.approval_focus
            .get(&(request_id.to_owned(), choice_id.to_owned()))
            .cloned()
    }

    pub fn toggle_picker(&mut self, picker: OpenPicker) {
        if self.open_picker == Some(picker) {
            self.open_picker = None;
        } else {
            self.open_picker = Some(picker);
        }
    }

    /// Elapsed seconds for the given session's busy turn, if running.
    pub fn elapsed_secs(&self, session_id: &str) -> u64 {
        self.turn_started_at
            .get(session_id)
            .map(|started| started.elapsed().as_secs())
            .unwrap_or(0)
    }

    /// The provider currently shown for the selected thread.
    pub fn selected_provider(&self, state: &ViewState) -> Provider {
        if let Some(session) = state.selected_agent() {
            return session_provider(session);
        }
        if let Some(thread) = state.selected_thread() {
            if let Some(preferred) = self.preferred_provider.get(&thread.id) {
                return *preferred;
            }
            if let Some(provider) = thread.provider {
                return provider;
            }
        }
        Provider::Claude
    }

    /// Synchronizes markdown/diff/focus caches and timers with the view model.
    pub fn sync(
        &mut self,
        state: &ViewState,
        scroller: &MessageList,
        window: &mut Window,
        cx: &mut Context<Shell>,
    ) {
        // Drop rename/switch state if the selected thread changed.
        let selected_id = state.selected.as_deref();
        if self
            .renaming
            .as_ref()
            .is_some_and(|r| Some(r.thread_id.as_str()) != selected_id)
        {
            self.renaming = None;
        }
        if self
            .pending_switch
            .as_ref()
            .is_some_and(|p| Some(p.thread_id.as_str()) != selected_id)
        {
            self.pending_switch = None;
        }

        // Sync persisted agent message markdown caches.
        let active_msg_ids: HashSet<&str> = state
            .messages
            .iter()
            .filter(|m| m.role == Role::Agent)
            .map(|m| m.id.as_str())
            .collect();
        self.message_views
            .retain(|id, _| active_msg_ids.contains(id.as_str()));

        for (index, msg) in state.messages.iter().enumerate() {
            if msg.role != Role::Agent {
                continue;
            }
            if let Some(cached) = self.message_views.get(&msg.id) {
                let changed = cached.view.read(cx).document().source() != msg.body;
                if changed {
                    cached.view.update(cx, |view, cx| {
                        view.set_text(msg.body.clone(), cx);
                    });
                    if index < scroller.item_count() {
                        scroller.remeasure_items(index..index + 1);
                    }
                }
            } else {
                let cached = new_markdown(&msg.body, cx);
                self.message_views.insert(msg.id.clone(), cached);
            }
        }

        // Track turn start instants for elapsed time display.
        self.turn_started_at
            .retain(|id, _| state.agents.get(id).is_some_and(|agent| agent.busy));
        for (id, agent) in &state.agents {
            if agent.busy {
                self.turn_started_at
                    .entry(id.clone())
                    .or_insert_with(Instant::now);
            }
        }

        // Sync live turn caches.
        if let Some(turn) = state.live_turn() {
            self.sync_live_turn(turn, cx);
        } else {
            self.live_session = None;
            self.live_view = None;
            self.tool_expanded.clear();
            self.tool_diffs.clear();
            self.tool_texts.clear();
            self.approval_focus.clear();
            self.pending_switch = None;
        }

        // Keep a 1-second tick running only while the selected thread's turn is busy.
        let selected_busy = state.live_turn().is_some_and(|turn| turn.busy);
        if selected_busy {
            if self.timer_task.is_none() {
                self.timer_task = Some(cx.spawn_in(window, async move |this, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        let keep_going = this
                            .update(cx, |shell, cx| {
                                let busy = shell.state.live_turn().is_some_and(|turn| turn.busy);
                                if busy {
                                    cx.notify();
                                } else {
                                    shell.chat.timer_task = None;
                                }
                                busy
                            })
                            .unwrap_or(false);
                        if !keep_going {
                            break;
                        }
                    }
                }));
            }
        } else {
            self.timer_task = None;
        }
    }

    fn sync_live_turn(&mut self, turn: &AgentState, cx: &mut Context<Shell>) {
        // Reset live markdown view when switching sessions.
        if self.live_session.as_deref() != Some(&turn.session_id) {
            self.live_session = Some(turn.session_id.clone());
            self.live_view = None;
            self.tool_diffs.clear();
            self.tool_texts.clear();
            self.approval_focus.clear();
        }

        // Incremental streaming append for live text.
        if turn.text.is_empty() {
            self.live_view = None;
        } else if let Some(cached) = &self.live_view {
            let current_len = cached.view.read(cx).document().source().len();
            let same_prefix = cached.view.read(cx).document().source()
                == turn.text.get(..current_len).unwrap_or("");
            if same_prefix && turn.text.len() > current_len {
                let delta = &turn.text[current_len..];
                cached.view.update(cx, |view, cx| view.append(delta, cx));
            } else if !same_prefix || turn.text.len() != current_len {
                cached
                    .view
                    .update(cx, |view, cx| view.set_text(turn.text.clone(), cx));
            }
        } else {
            self.live_view = Some(new_markdown(&turn.text, cx));
        }

        // Sync tool diff and text caches.
        let mut active_diffs = HashSet::new();
        let mut active_texts = HashSet::new();
        for tool in &turn.tools {
            for (index, content) in tool.content.iter().enumerate() {
                match content {
                    ToolContent::Diff {
                        path,
                        old_text,
                        new_text,
                    } => {
                        let key = (tool.id.clone(), index);
                        active_diffs.insert(key.clone());
                        let needs_update = self.tool_diffs.get(&key).is_none_or(|cached| {
                            cached.path != *path
                                || cached.old_text != *old_text
                                || cached.new_text != *new_text
                        });
                        if needs_update {
                            let (view, rows) =
                                tool_card::new_diff_view(path, old_text.as_deref(), new_text, cx);
                            self.tool_diffs.insert(
                                key,
                                CachedDiff {
                                    path: path.clone(),
                                    old_text: old_text.clone(),
                                    new_text: new_text.clone(),
                                    view,
                                    rows,
                                },
                            );
                        }
                    }
                    ToolContent::Text { text } => {
                        let key = (tool.id.clone(), index);
                        active_texts.insert(key.clone());
                        if let Some(cached) = self.tool_texts.get(&key) {
                            if cached.view.read(cx).document().source() != text {
                                cached
                                    .view
                                    .update(cx, |view, cx| view.set_text(text.clone(), cx));
                            }
                        } else {
                            self.tool_texts.insert(key, new_markdown(text, cx));
                        }
                    }
                    ToolContent::Terminal { .. } => {}
                }
            }
        }
        self.tool_diffs.retain(|key, _| active_diffs.contains(key));
        self.tool_texts.retain(|key, _| active_texts.contains(key));

        // Sync keyboard focus handles for pending approval buttons.
        let mut active_approvals = HashSet::new();
        for req in &turn.permissions {
            for choice in &req.choices {
                let key = (req.id.clone(), choice.id.clone());
                active_approvals.insert(key.clone());
                self.approval_focus
                    .entry(key)
                    .or_insert_with(|| cx.focus_handle());
            }
        }
        self.approval_focus
            .retain(|key, _| active_approvals.contains(key));
    }
}

fn new_markdown(text: &str, cx: &mut Context<Shell>) -> CachedMarkdown {
    let view = cx.new(|cx| MarkdownView::new(text.to_owned(), Theme::default(), cx));
    let open_url = cx.subscribe(&view, |_this, _view, event: &OpenUrl, cx| {
        ChatState::open_external_url(&event.url, cx);
    });
    CachedMarkdown {
        view,
        _open_url: open_url,
    }
}

pub fn provider_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "Claude",
        Provider::Codex => "Codex",
    }
}

pub fn provider_to_kind(provider: Provider) -> AgentKind {
    match provider {
        Provider::Claude => AgentKind::Claude,
        Provider::Codex => AgentKind::Codex,
    }
}

pub fn session_provider(session: &Session) -> Provider {
    if session.program.to_ascii_lowercase().contains("codex") {
        Provider::Codex
    } else {
        Provider::Claude
    }
}

pub fn format_elapsed(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}
