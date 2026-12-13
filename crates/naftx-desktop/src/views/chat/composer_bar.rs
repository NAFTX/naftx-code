//! Composer controls bar: agent picker (Claude/Codex with busy confirmation),
//! model and reasoning/thought pickers, permission mode picker (with Full access
//! warning), Plan toggle, and Start affordance.

use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, rgb,
};
use naftx_protocol::{AgentMode, AgentOption, ModePreset, OptionCategory, Provider};

use super::{OpenPicker, provider_name};
use crate::app::Shell;
use crate::theme;
use crate::ui::button::Button;

const WARNING_COLOR: u32 = 0xf59e0b;
const WARNING_BG: u32 = 0x2a1f0d;

pub fn mode_label(mode: &AgentMode) -> String {
    match mode.preset {
        Some(ModePreset::Supervised) => "Supervised".to_owned(),
        Some(ModePreset::AutoAcceptEdits) => "Auto-accept edits".to_owned(),
        Some(ModePreset::FullAccess) => "Full access".to_owned(),
        Some(ModePreset::Plan) => "Plan".to_owned(),
        None => mode.name.clone(),
    }
}

pub fn model_option(options: &[AgentOption]) -> Option<&AgentOption> {
    options
        .iter()
        .find(|opt| opt.category == OptionCategory::Model)
        .or_else(|| {
            options
                .iter()
                .find(|opt| opt.category == OptionCategory::ModelConfig)
        })
}

pub fn thought_option(options: &[AgentOption]) -> Option<&AgentOption> {
    options
        .iter()
        .find(|opt| opt.category == OptionCategory::ThoughtLevel)
}

pub fn plan_mode(modes: &[AgentMode]) -> Option<&AgentMode> {
    modes
        .iter()
        .find(|mode| mode.preset == Some(ModePreset::Plan))
}

pub fn permission_modes(modes: &[AgentMode]) -> Vec<&AgentMode> {
    modes
        .iter()
        .filter(|mode| mode.preset != Some(ModePreset::Plan))
        .collect()
}

/// Renders the optional banners (busy switch confirmation, start affordance),
/// open picker menu, and the compact picker bar beneath the composer input.
pub fn section(shell: &Shell, ready: bool, cx: &mut Context<Shell>) -> AnyElement {
    let thread = shell.state.selected_thread();
    let thread_id = thread.map(|t| t.id.as_str());
    let active_session = shell.state.selected_agent();
    let active_state = shell.state.selected_agent_state();
    let starting = shell.starting.is_some();
    let provider = shell.chat.selected_provider(&shell.state);
    let controls_ready = ready && active_session.is_some() && !starting;

    let settings = active_state.map(|state| &state.settings);
    let model_opt = settings.and_then(|s| model_option(&s.options));
    let thought_opt = settings.and_then(|s| thought_option(&s.options));
    let modes = settings.map(|s| s.modes.as_slice()).unwrap_or(&[]);
    let current_mode_id = settings.and_then(|s| s.mode.as_deref());
    let current_mode = current_mode_id.and_then(|id| modes.iter().find(|m| m.id == id));
    let plan = plan_mode(modes);
    let perm_modes = permission_modes(modes);
    let in_plan = current_mode.is_some_and(|m| m.preset == Some(ModePreset::Plan));
    let is_full_access = current_mode.is_some_and(|m| m.preset == Some(ModePreset::FullAccess));

    // Pending agent-switch confirmation when a turn is busy.
    let switch_banner = shell
        .chat
        .pending_switch
        .as_ref()
        .filter(|pending| Some(pending.thread_id.as_str()) == thread_id)
        .map(|pending| {
            let target = pending.target;
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(rgb(WARNING_BG))
                .border_1()
                .border_color(rgb(WARNING_COLOR))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(WARNING_COLOR))
                        .child(format!(
                            "A turn is running. Switch this thread to {}?",
                            provider_name(target)
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("confirm-switch-agent")
                                .label(format!("Switch to {}", provider_name(target)))
                                .primary()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_switch_agent(window, cx);
                                })),
                        )
                        .child(
                            Button::new("cancel-switch-agent")
                                .label("Cancel")
                                .ghost()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_switch_agent(cx);
                                })),
                        ),
                )
        });

    // Not-started affordance.
    let start_banner = (thread.is_some() && active_session.is_none()).then(|| {
        let starting_this = shell.starting.as_deref() == thread_id;
        let name = provider_name(provider);
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(theme::color(theme::PANEL))
            .border_1()
            .border_color(theme::color(theme::BORDER))
            .child(crate::views::label(format!(
                "{name} is not started. Messages are saved as notes."
            )))
            .child(
                Button::new("composer-start-agent")
                    .label(if starting_this {
                        format!("Starting {name}…")
                    } else {
                        format!("Start {name}")
                    })
                    .primary()
                    .disabled(!ready || starting)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_agent_kind(super::provider_to_kind(provider), window, cx);
                    })),
            )
    });

    // Open dropdown menu above the controls row.
    let dropdown = shell.chat.open_picker.and_then(|open| match open {
        OpenPicker::Agent => Some(agent_menu(provider, cx)),
        OpenPicker::Model => model_opt.map(|opt| option_menu("model", opt, cx)),
        OpenPicker::ThoughtLevel => thought_opt.map(|opt| option_menu("thought", opt, cx)),
        OpenPicker::Mode => {
            (!perm_modes.is_empty()).then(|| mode_menu(&perm_modes, current_mode_id, cx))
        }
    });

    // Picker pills.
    let agent_pill = pill(
        "picker-agent",
        format!("{} ▾", provider_name(provider)),
        shell.chat.open_picker == Some(OpenPicker::Agent),
        false,
        !ready || starting,
    )
    .on_click(cx.listener(|this, _, _, cx| {
        this.chat.toggle_picker(OpenPicker::Agent);
        cx.notify();
    }));

    let model_label = model_opt
        .and_then(|opt| {
            opt.values
                .iter()
                .find(|v| v.id == opt.value)
                .map(|v| v.name.clone())
        })
        .unwrap_or_else(|| "Model".to_owned());
    let model_disabled = !controls_ready || model_opt.is_none();
    let mut model_pill = pill(
        "picker-model",
        format!("{model_label} ▾"),
        shell.chat.open_picker == Some(OpenPicker::Model),
        false,
        model_disabled,
    );
    if !model_disabled {
        model_pill = model_pill.on_click(cx.listener(|this, _, _, cx| {
            this.chat.toggle_picker(OpenPicker::Model);
            cx.notify();
        }));
    }

    let thought_pill = thought_opt.map(|opt| {
        let label = opt
            .values
            .iter()
            .find(|v| v.id == opt.value)
            .map(|v| v.name.clone())
            .unwrap_or_else(|| opt.name.clone());
        let disabled = !controls_ready;
        let mut el = pill(
            "picker-thought",
            format!("{label} ▾"),
            shell.chat.open_picker == Some(OpenPicker::ThoughtLevel),
            false,
            disabled,
        );
        if !disabled {
            el = el.on_click(cx.listener(|this, _, _, cx| {
                this.chat.toggle_picker(OpenPicker::ThoughtLevel);
                cx.notify();
            }));
        }
        el
    });

    let perm_label = if in_plan {
        "Plan (read-only)".to_owned()
    } else if let Some(mode) = current_mode {
        mode_label(mode)
    } else {
        "Mode".to_owned()
    };
    let mode_disabled = !controls_ready || perm_modes.is_empty();
    let mut mode_pill = pill(
        "picker-mode",
        format!("{perm_label} ▾"),
        shell.chat.open_picker == Some(OpenPicker::Mode),
        is_full_access,
        mode_disabled,
    );
    if !mode_disabled {
        mode_pill = mode_pill.on_click(cx.listener(|this, _, _, cx| {
            this.chat.toggle_picker(OpenPicker::Mode);
            cx.notify();
        }));
    }

    let plan_disabled = !controls_ready || plan.is_none();
    let mut plan_pill = pill(
        "toggle-plan",
        if in_plan { "Plan: On" } else { "Plan" },
        in_plan,
        false,
        plan_disabled,
    );
    if !plan_disabled {
        plan_pill = plan_pill.on_click(cx.listener(|this, _, window, cx| {
            this.toggle_plan_mode(window, cx);
        }));
    }

    let controls_row = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(agent_pill)
        .child(model_pill)
        .children(thought_pill)
        .child(mode_pill)
        .child(plan_pill);

    div()
        .flex()
        .flex_col()
        .gap_2()
        .children(switch_banner)
        .children(start_banner)
        .children(dropdown)
        .child(controls_row)
        .into_any_element()
}

fn pill(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    warning: bool,
    disabled: bool,
) -> gpui::Stateful<gpui::Div> {
    let (bg, fg, border) = if warning {
        (
            rgb(WARNING_BG).into(),
            rgb(WARNING_COLOR).into(),
            rgb(WARNING_COLOR).into(),
        )
    } else if active {
        (
            theme::color(theme::PANEL),
            theme::color(theme::ACCENT_HOVER),
            theme::color(theme::ACCENT),
        )
    } else {
        (
            theme::color(theme::PANEL),
            theme::color(theme::TEXT),
            theme::color(theme::BORDER),
        )
    };

    let base = div()
        .id(id.into())
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_xs()
        .text_color(fg)
        .child(label.into());

    if disabled {
        base.opacity(0.45)
    } else {
        base.cursor_pointer()
            .hover(|style| style.border_color(theme::color(theme::ACCENT_HOVER)))
    }
}

fn menu_container(children: impl IntoIterator<Item = AnyElement>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded_md()
        .bg(theme::color(theme::PANEL))
        .border_1()
        .border_color(theme::color(theme::BORDER))
        .children(children)
        .into_any_element()
}

fn agent_menu(current: Provider, cx: &mut Context<Shell>) -> AnyElement {
    let items = [Provider::Claude, Provider::Codex].into_iter().map(|prov| {
        let selected = prov == current;
        div()
            .id(SharedString::from(format!(
                "agent-opt-{}",
                provider_name(prov).to_lowercase()
            )))
            .px_2()
            .py_1()
            .rounded_sm()
            .cursor_pointer()
            .text_xs()
            .text_color(if selected {
                theme::color(theme::ACCENT_HOVER)
            } else {
                theme::color(theme::TEXT)
            })
            .hover(|style| style.bg(theme::color(theme::BORDER)))
            .child(if selected {
                format!("✓ {}", provider_name(prov))
            } else {
                format!("  {}", provider_name(prov))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.request_switch_agent(prov, window, cx);
            }))
            .into_any_element()
    });
    menu_container(items)
}

fn option_menu(prefix: &str, option: &AgentOption, cx: &mut Context<Shell>) -> AnyElement {
    let mut rows: Vec<AnyElement> = Vec::new();
    let mut last_group: Option<&str> = None;
    for (idx, val) in option.values.iter().enumerate() {
        if val.group.as_deref() != last_group {
            last_group = val.group.as_deref();
            if let Some(group) = last_group {
                rows.push(crate::views::label(group.to_owned()).into_any_element());
            }
        }
        let selected = val.id == option.value;
        let opt_id = option.id.clone();
        let val_id = val.id.clone();
        rows.push(
            div()
                .id(SharedString::from(format!("{prefix}-opt-{idx}")))
                .px_2()
                .py_1()
                .rounded_sm()
                .cursor_pointer()
                .text_xs()
                .text_color(if selected {
                    theme::color(theme::ACCENT_HOVER)
                } else {
                    theme::color(theme::TEXT)
                })
                .hover(|style| style.bg(theme::color(theme::BORDER)))
                .child(if selected {
                    format!("✓ {}", val.name)
                } else {
                    format!("  {}", val.name)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.chat.open_picker = None;
                    this.set_agent_option(opt_id.clone(), val_id.clone(), window, cx);
                }))
                .into_any_element(),
        );
    }
    menu_container(rows)
}

fn mode_menu(
    modes: &[&AgentMode],
    current_id: Option<&str>,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let rows = modes.iter().enumerate().map(|(idx, mode)| {
        let selected = current_id == Some(mode.id.as_str());
        let is_full = mode.preset == Some(ModePreset::FullAccess);
        let label = mode_label(mode);
        let mode_id = mode.id.clone();
        let text_color = if is_full {
            rgb(WARNING_COLOR).into()
        } else if selected {
            theme::color(theme::ACCENT_HOVER)
        } else {
            theme::color(theme::TEXT)
        };
        div()
            .id(SharedString::from(format!("mode-opt-{idx}")))
            .px_2()
            .py_1()
            .rounded_sm()
            .cursor_pointer()
            .text_xs()
            .text_color(text_color)
            .hover(|style| style.bg(theme::color(theme::BORDER)))
            .child(if selected {
                format!("✓ {label}")
            } else {
                format!("  {label}")
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.chat.open_picker = None;
                this.choose_permission_mode(mode_id.clone(), window, cx);
            }))
            .into_any_element()
    });
    menu_container(rows)
}
