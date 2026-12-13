//! Right pane: git status, target picker, file summary, unified diff, and
//! commit / push / pull-request / revert-turn controls.

pub mod render;

use std::process::Command;

use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};
use naftx_protocol::client::ClientError;
use naftx_protocol::{
    CommitSummary, Diff, DiffTarget, FileChange, FileDiff, GitStatus, PullRequest, TurnCheckpoint,
};

use crate::app::Shell;
use crate::keymap::ToggleDiffPanel;
use crate::state::Connection;
use crate::theme;
use crate::ui::button::Button;
use crate::ui::text_input::{TextInput, TextInputState};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitApiError {
    pub code: Option<String>,
    pub message: String,
}

impl GitApiError {
    pub fn from_client_error(err: &ClientError) -> Self {
        match err {
            ClientError::Api { code, message, .. } => Self {
                code: Some(code.clone()),
                message: message.clone(),
            },
            other => Self {
                code: None,
                message: other.to_string(),
            },
        }
    }
}

pub struct DiffPanelState {
    pub thread_id: Option<String>,
    pub status: Option<GitStatus>,
    pub turns: Vec<TurnCheckpoint>,
    pub commits: Vec<CommitSummary>,
    pub target: DiffTarget,
    /// Fast file summary fetched with `files_only = true`.
    pub file_summary: Option<Diff>,
    /// Full diff with hunks fetched with `files_only = false`.
    pub full_diff: Option<Diff>,
    pub selected_file: Option<String>,
    pub loading: bool,
    pub error: Option<GitApiError>,
    pub commit_open: bool,
    pub commit_input: Entity<TextInputState>,
    pub committing: bool,
    pub pushing: bool,
    pub push_note: Option<String>,
    pub pr_open: bool,
    pub pr_title_input: Entity<TextInputState>,
    pub pr_body_input: Entity<TextInputState>,
    pub creating_pr: bool,
    pub pull_request: Option<PullRequest>,
    pub confirm_revert_turn: Option<u32>,
    pub reverting: bool,
    pub fetch_seq: u64,
    #[cfg(test)]
    pub requested_targets: Vec<(String, DiffTarget, bool)>,
}

impl DiffPanelState {
    pub fn new(cx: &mut Context<Shell>) -> Self {
        Self {
            thread_id: None,
            status: None,
            turns: Vec::new(),
            commits: Vec::new(),
            target: DiffTarget::Uncommitted,
            file_summary: None,
            full_diff: None,
            selected_file: None,
            loading: false,
            error: None,
            commit_open: false,
            commit_input: cx.new(|cx| TextInputState::new(cx).placeholder("Commit message")),
            committing: false,
            pushing: false,
            push_note: None,
            pr_open: false,
            pr_title_input: cx.new(|cx| TextInputState::new(cx).placeholder("Pull request title")),
            pr_body_input: cx
                .new(|cx| TextInputState::new(cx).placeholder("Description (optional)")),
            creating_pr: false,
            pull_request: None,
            confirm_revert_turn: None,
            reverting: false,
            fetch_seq: 0,
            #[cfg(test)]
            requested_targets: Vec::new(),
        }
    }

    pub fn reset_for_thread(&mut self, thread_id: Option<String>) {
        if self.thread_id == thread_id {
            return;
        }
        self.thread_id = thread_id;
        self.status = None;
        self.turns.clear();
        self.commits.clear();
        self.target = DiffTarget::Uncommitted;
        self.file_summary = None;
        self.full_diff = None;
        self.selected_file = None;
        self.loading = false;
        self.error = None;
        self.commit_open = false;
        self.push_note = None;
        self.pr_open = false;
        self.pull_request = None;
        self.confirm_revert_turn = None;
        self.fetch_seq = self.fetch_seq.wrapping_add(1);
    }

    pub fn upsert_checkpoint(&mut self, checkpoint: TurnCheckpoint) {
        if let Some(existing) = self.turns.iter_mut().find(|t| t.turn == checkpoint.turn) {
            *existing = checkpoint;
        } else {
            self.turns.push(checkpoint);
            self.turns.sort_by_key(|t| t.turn);
        }
    }

    /// The turn number eligible for revert under the active target, if any.
    pub fn active_revertible_turn(&self) -> Option<u32> {
        match self.target {
            DiffTarget::LatestTurn => self.turns.last().map(|t| t.turn),
            DiffTarget::Turn { turn } => Some(turn),
            DiffTarget::Uncommitted | DiffTarget::Commit { .. } | DiffTarget::Branch => None,
        }
    }
}

/// Opens an `http://` or `https://` URL in the OS browser. Only called on explicit click.
pub fn open_url_in_browser(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    #[cfg(windows)]
    {
        let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
}

fn change_badge(change: FileChange) -> (&'static str, u32) {
    match change {
        FileChange::Added => ("A", theme::DIFF_ADD),
        FileChange::Deleted => ("D", theme::DIFF_DEL),
        FileChange::Modified => ("M", theme::ACCENT_HOVER),
        FileChange::Renamed => ("R", theme::ACCENT_HOVER),
        FileChange::Copied => ("C", theme::DIFF_ADD),
        FileChange::TypeChanged => ("T", theme::MUTED),
    }
}

fn header(shell: &Shell, cx: &mut Context<Shell>) -> AnyElement {
    let status = shell.diff.status.as_ref();
    let branch = status
        .and_then(|s| s.branch.as_deref())
        .or_else(|| status.and_then(|s| s.head.as_deref()))
        .unwrap_or("—");

    let mut meta: Vec<AnyElement> = Vec::new();
    if let Some(status) = status {
        let (ahead, behind) = if status.upstream.is_some() {
            (status.ahead, status.behind)
        } else {
            (status.ahead_of_base, status.behind_base)
        };
        if ahead > 0 || behind > 0 {
            meta.push(
                div()
                    .px_1()
                    .rounded_sm()
                    .bg(theme::color(theme::BASE))
                    .text_xs()
                    .text_color(theme::color(theme::MUTED))
                    .child(format!("↑{ahead} ↓{behind}"))
                    .into_any_element(),
            );
        }
        let changed = status.changed_files;
        meta.push(
            div()
                .px_1()
                .rounded_sm()
                .bg(theme::color(theme::BASE))
                .text_xs()
                .text_color(theme::color(if changed > 0 {
                    theme::ACCENT_HOVER
                } else {
                    theme::MUTED
                }))
                .child(format!(
                    "{changed} {}",
                    if changed == 1 { "file" } else { "files" }
                ))
                .into_any_element(),
        );
    }

    div()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(theme::color(theme::BORDER))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(div().text_sm().truncate().child(branch.to_owned()))
                .children(meta),
        )
        .child(
            Button::new("diff-refresh")
                .label("Refresh")
                .ghost()
                .disabled(
                    shell.state.selected.is_none() || shell.state.connection != Connection::Online,
                )
                .on_click(cx.listener(|this, _, window, cx| this.refresh_diff(window, cx))),
        )
        .child(Button::new("diff-hide").label("×").ghost().on_click(
            cx.listener(|this, _, window, cx| this.toggle_diff_panel(&ToggleDiffPanel, window, cx)),
        ))
        .into_any_element()
}

fn actions_bar(shell: &Shell, cx: &mut Context<Shell>) -> AnyElement {
    let ready = shell.state.selected.is_some()
        && shell.state.connection == Connection::Online
        && !shell.state.needs_privacy_prompt();
    let d = &shell.diff;

    let pr_button = match &d.pull_request {
        Some(pr) => {
            let url = pr.url.clone();
            let label = match pr.number {
                Some(n) => format!("PR #{n}"),
                None => "Open PR".to_owned(),
            };
            Button::new("open-pr-url")
                .label(label)
                .primary()
                .on_click(move |_, _, _| open_url_in_browser(&url))
        }
        None => Button::new("toggle-pr-form")
            .label("Create PR")
            .ghost()
            .disabled(!ready || d.creating_pr)
            .on_click(cx.listener(|this, _, _, cx| {
                this.diff.pr_open = !this.diff.pr_open;
                if this.diff.pr_open {
                    this.diff.commit_open = false;
                }
                cx.notify();
            })),
    };

    let commit_form = d.commit_open.then(|| {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded_md()
            .bg(theme::color(theme::BASE))
            .border_1()
            .border_color(theme::color(theme::BORDER))
            .child(TextInput::new(&d.commit_input).disabled(d.committing))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel-commit")
                            .label("Cancel")
                            .ghost()
                            .disabled(d.committing)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.diff.commit_open = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("submit-commit")
                            .label(if d.committing {
                                "Committing…"
                            } else {
                                "Commit"
                            })
                            .primary()
                            .disabled(!ready || d.committing)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.git_commit(window, cx)),
                            ),
                    ),
            )
    });

    let pr_form = d.pr_open.then(|| {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded_md()
            .bg(theme::color(theme::BASE))
            .border_1()
            .border_color(theme::color(theme::BORDER))
            .child(TextInput::new(&d.pr_title_input).disabled(d.creating_pr))
            .child(TextInput::new(&d.pr_body_input).disabled(d.creating_pr))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel-pr")
                            .label("Cancel")
                            .ghost()
                            .disabled(d.creating_pr)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.diff.pr_open = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("submit-pr")
                            .label(if d.creating_pr {
                                "Creating…"
                            } else {
                                "Create PR"
                            })
                            .primary()
                            .disabled(!ready || d.creating_pr)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.git_create_pr(window, cx)),
                            ),
                    ),
            )
    });

    let pr_url_row = d.pull_request.as_ref().map(|pr| {
        let url = pr.url.clone();
        let display = pr.url.clone();
        div()
            .id("pr-url-link")
            .px_2()
            .py_1()
            .rounded_sm()
            .bg(theme::color(theme::BASE))
            .border_1()
            .border_color(theme::color(theme::BORDER))
            .text_xs()
            .text_color(theme::color(theme::ACCENT_HOVER))
            .cursor_pointer()
            .truncate()
            .on_click(move |_, _, _| open_url_in_browser(&url))
            .child(display)
    });

    let error_banner = d.error.as_ref().map(|err| {
        let text = match &err.code {
            Some(code) => format!("[{code}] {}", err.message),
            None => err.message.clone(),
        };
        div()
            .p_2()
            .rounded_md()
            .bg(theme::color(theme::BASE))
            .border_1()
            .border_color(theme::color(theme::DIFF_DEL))
            .text_xs()
            .text_color(theme::color(theme::DIFF_DEL))
            .child(text)
    });

    let push_note = d.push_note.as_ref().map(|note| {
        div()
            .px_2()
            .py_1()
            .rounded_sm()
            .bg(theme::color(theme::BASE))
            .text_xs()
            .text_color(theme::color(theme::DIFF_ADD))
            .child(note.clone())
    });

    div()
        .flex()
        .flex_col()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(theme::color(theme::BORDER))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    Button::new("toggle-commit-form")
                        .label("Commit")
                        .ghost()
                        .disabled(!ready || d.committing)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.diff.commit_open = !this.diff.commit_open;
                            if this.diff.commit_open {
                                this.diff.pr_open = false;
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("git-push")
                        .label(if d.pushing { "Pushing…" } else { "Push" })
                        .ghost()
                        .disabled(!ready || d.pushing)
                        .on_click(cx.listener(|this, _, window, cx| this.git_push(window, cx))),
                )
                .child(pr_button),
        )
        .children(commit_form)
        .children(pr_form)
        .children(pr_url_row)
        .children(push_note)
        .children(error_banner)
        .into_any_element()
}

fn target_pill(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    target: DiffTarget,
    cx: &mut Context<Shell>,
) -> Button {
    let btn = Button::new(id.into()).label(label.into());
    let btn = if active { btn.primary() } else { btn.ghost() };
    btn.on_click(
        cx.listener(move |this, _, window, cx| this.select_diff_target(target.clone(), window, cx)),
    )
}

fn target_picker(shell: &Shell, cx: &mut Context<Shell>) -> AnyElement {
    let d = &shell.diff;
    let agent_busy = shell
        .state
        .selected
        .as_deref()
        .is_some_and(|id| shell.state.agent_busy(id));

    let primary_row = div()
        .flex()
        .flex_wrap()
        .gap_1()
        .child(target_pill(
            "target-uncommitted",
            "Uncommitted",
            d.target == DiffTarget::Uncommitted,
            DiffTarget::Uncommitted,
            cx,
        ))
        .child(target_pill(
            "target-latest-turn",
            "Latest turn",
            d.target == DiffTarget::LatestTurn,
            DiffTarget::LatestTurn,
            cx,
        ))
        .child(target_pill(
            "target-branch",
            "Branch",
            d.target == DiffTarget::Branch,
            DiffTarget::Branch,
            cx,
        ));

    let turns_row = (!d.turns.is_empty()).then(|| {
        let pills: Vec<Button> = d
            .turns
            .iter()
            .rev()
            .map(|t| {
                let target = DiffTarget::Turn { turn: t.turn };
                target_pill(
                    format!("target-turn-{}", t.turn),
                    format!("Turn {}", t.turn),
                    d.target == target,
                    target,
                    cx,
                )
            })
            .collect();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(super::label("Turns:"))
            .children(pills)
    });

    let commits_row = (!d.commits.is_empty()).then(|| {
        let pills: Vec<Button> = d
            .commits
            .iter()
            .take(8)
            .map(|c| {
                let target = DiffTarget::Commit { id: c.id.clone() };
                target_pill(
                    format!("target-commit-{}", c.short_id),
                    c.short_id.clone(),
                    d.target == target,
                    target,
                    cx,
                )
            })
            .collect();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(super::label("Commits:"))
            .children(pills)
    });

    let revert_section = d.active_revertible_turn().map(|turn| {
        if d.confirm_revert_turn == Some(turn) {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .p_2()
                .rounded_md()
                .bg(theme::color(theme::BASE))
                .border_1()
                .border_color(theme::color(theme::ACCENT))
                .child(super::label(format!(
                    "Revert worktree to before Turn {turn}?"
                )))
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(
                            Button::new("confirm-revert-turn")
                                .label(if d.reverting {
                                    "Reverting…"
                                } else {
                                    "Revert"
                                })
                                .primary()
                                .disabled(agent_busy || d.reverting)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_revert_turn_now(window, cx)
                                })),
                        )
                        .child(
                            Button::new("cancel-revert-turn")
                                .label("Cancel")
                                .ghost()
                                .disabled(d.reverting)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.cancel_revert_turn(cx)),
                                ),
                        ),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(super::label(if agent_busy {
                    "Revert disabled while agent is busy"
                } else {
                    "Restore worktree before this turn"
                }))
                .child(
                    Button::new("request-revert-turn")
                        .label(format!("Revert turn {turn}"))
                        .ghost()
                        .disabled(agent_busy || d.reverting)
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.request_revert_turn(turn, cx)),
                        ),
                )
                .into_any_element()
        }
    });

    div()
        .flex()
        .flex_col()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(theme::color(theme::BORDER))
        .child(primary_row)
        .children(turns_row)
        .children(commits_row)
        .children(revert_section)
        .into_any_element()
}

fn file_list(files: &[FileDiff], selected: Option<&str>, cx: &mut Context<Shell>) -> AnyElement {
    let rows: Vec<AnyElement> = files
        .iter()
        .enumerate()
        .map(|(idx, file)| {
            let (tag, color) = change_badge(file.change);
            let is_selected = selected == Some(file.path.as_str());
            let path = file.path.clone();
            div()
                .id(SharedString::from(format!("diff-file-{idx}")))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_sm()
                .bg(theme::color(if is_selected {
                    theme::BORDER
                } else {
                    theme::BASE
                }))
                .cursor_pointer()
                .hover(|style| style.bg(theme::color(theme::BORDER)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.diff.selected_file.as_deref() == Some(path.as_str()) {
                        this.diff.selected_file = None;
                    } else {
                        this.diff.selected_file = Some(path.clone());
                    }
                    cx.notify();
                }))
                .child(div().text_xs().text_color(theme::color(color)).child(tag))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .truncate()
                        .child(file.path.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::color(theme::DIFF_ADD))
                        .child(format!("+{}", file.additions)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::color(theme::DIFF_DEL))
                        .child(format!("-{}", file.deletions)),
                )
                .into_any_element()
        })
        .collect();

    div()
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded_md()
        .bg(theme::color(theme::BASE))
        .border_1()
        .border_color(theme::color(theme::BORDER))
        .child(super::label(format!(
            "Files ({}) — click to filter",
            files.len()
        )))
        .children(rows)
        .into_any_element()
}

pub fn pane(shell: &Shell, cx: &mut Context<Shell>) -> AnyElement {
    let d = &shell.diff;
    let summary_files = d
        .file_summary
        .as_ref()
        .or(d.full_diff.as_ref())
        .map(|diff| diff.files.as_slice());

    let content: AnyElement = if shell.state.selected.is_none() {
        div()
            .p_4()
            .child(super::label("Select a thread to inspect its diff."))
            .into_any_element()
    } else if d.loading && summary_files.is_none() {
        div()
            .p_4()
            .child(super::label("Loading diff…"))
            .into_any_element()
    } else {
        let files_block = summary_files
            .filter(|files| !files.is_empty())
            .map(|files| file_list(files, d.selected_file.as_deref(), cx));
        let hunks_block = match &d.full_diff {
            Some(diff) => render::diff_files(&diff.files, d.selected_file.as_deref()),
            None if d.loading => div()
                .p_3()
                .child(super::label("Loading hunks…"))
                .into_any_element(),
            None => div()
                .p_3()
                .child(super::label("No diff loaded."))
                .into_any_element(),
        };
        div()
            .id("diff-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .p_3()
            .overflow_y_scroll()
            .children(files_block)
            .child(hunks_block)
            .into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(440.))
        .h_full()
        .bg(theme::color(theme::PANEL))
        .border_l_1()
        .border_color(theme::color(theme::BORDER))
        .child(header(shell, cx))
        .child(actions_bar(shell, cx))
        .child(target_picker(shell, cx))
        .child(content)
        .into_any_element()
}
