//! An agent's modes and session options, as ACP reports them.
//!
//! Agents describe their permission modes either as a `mode` config option or
//! with the older `modes` field. Both become [`AgentSettings::modes`]; every
//! other selectable option (the model, reasoning effort, …) becomes an
//! [`AgentOption`].

use agent_client_protocol::v1::schema::{
    SessionConfigId, SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigSelectOptions, SessionModeState,
};

use super::{AgentMode, AgentOption, AgentSettings, ModePreset, OptionCategory, OptionValue};

/// The key a thread's chosen mode is remembered under.
pub(crate) const MODE_KEY: &str = "mode";
/// The prefix of the keys chosen options are remembered under.
pub(super) const OPTION_KEY: &str = "option:";

/// A change an agent confirmed.
#[derive(Debug, Clone)]
pub(super) enum ControlChange {
    /// Its options, in full, as it now has them.
    Options(Vec<SessionConfigOption>),
    Mode(String),
    Settings(AgentSettings),
}

#[derive(Debug, Clone, Default)]
pub(super) struct Controls {
    pub(super) settings: AgentSettings,
    /// Set when the modes are a config option, which is then how they change.
    mode_option: Option<SessionConfigId>,
}

fn is_mode(option: &SessionConfigOption) -> bool {
    matches!(option.category, Some(SessionConfigOptionCategory::Mode))
        || option.id.to_string() == MODE_KEY
}

fn category(option: &SessionConfigOption) -> OptionCategory {
    match option.category {
        Some(SessionConfigOptionCategory::Model) => OptionCategory::Model,
        Some(SessionConfigOptionCategory::ModelConfig) => OptionCategory::ModelConfig,
        Some(SessionConfigOptionCategory::ThoughtLevel) => OptionCategory::ThoughtLevel,
        _ => OptionCategory::Other,
    }
}

/// A select option's current value and choices. Boolean options are left
/// out: no agent NAFTX ships offers one worth showing.
fn select(option: &SessionConfigOption) -> Option<(String, Vec<OptionValue>)> {
    let SessionConfigKind::Select(select) = &option.kind else {
        return None;
    };
    let value = |choice: &agent_client_protocol::v1::schema::SessionConfigSelectOption,
                 group: Option<&str>| OptionValue {
        id: choice.value.to_string(),
        name: choice.name.clone(),
        description: choice.description.clone(),
        group: group.map(str::to_owned),
    };
    let values = match &select.options {
        SessionConfigSelectOptions::Ungrouped(choices) => {
            choices.iter().map(|choice| value(choice, None)).collect()
        }
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| {
                group
                    .options
                    .iter()
                    .map(|choice| value(choice, Some(&group.name)))
            })
            .collect(),
        _ => Vec::new(),
    };
    Some((select.current_value.to_string(), values))
}

impl Controls {
    pub(super) fn new(
        modes: Option<&SessionModeState>,
        options: Option<&[SessionConfigOption]>,
    ) -> Self {
        let mut controls = Self::default();
        if let Some(modes) = modes {
            controls.settings.modes = modes
                .available_modes
                .iter()
                .map(|mode| {
                    let id = mode.id.to_string();
                    AgentMode {
                        preset: ModePreset::of(&id),
                        id,
                        name: mode.name.clone(),
                        description: mode.description.clone(),
                    }
                })
                .collect();
            controls.settings.mode = Some(modes.current_mode_id.to_string());
        }
        if let Some(options) = options {
            controls.absorb_options(options);
        }
        controls
    }

    /// Takes the agent's full list of options. Modes given the older way are
    /// kept unless the list has a mode option.
    pub(super) fn absorb_options(&mut self, options: &[SessionConfigOption]) {
        self.settings.options.clear();
        for option in options {
            let Some((value, values)) = select(option) else {
                continue;
            };
            if is_mode(option) {
                self.mode_option = Some(option.id.clone());
                self.settings.modes = values
                    .into_iter()
                    .map(|value| AgentMode {
                        preset: ModePreset::of(&value.id),
                        id: value.id,
                        name: value.name,
                        description: value.description,
                    })
                    .collect();
                self.settings.mode = Some(value);
                continue;
            }
            self.settings.options.push(AgentOption {
                id: option.id.to_string(),
                name: option.name.clone(),
                description: option.description.clone(),
                category: category(option),
                value,
                values,
            });
        }
    }

    pub(super) fn apply(&mut self, change: ControlChange) {
        match change {
            ControlChange::Settings(settings) => self.settings = settings,
            ControlChange::Options(options) => self.absorb_options(&options),
            ControlChange::Mode(mode) => self.settings.mode = Some(mode),
        }
    }

    pub(super) fn mode_option(&self) -> Option<&SessionConfigId> {
        self.mode_option.as_ref()
    }

    /// The mode in which the agent asks before it acts.
    pub(super) fn supervised(&self) -> Option<&str> {
        let mode = self
            .settings
            .modes
            .iter()
            .find(|mode| mode.preset == Some(ModePreset::Supervised))?;
        Some(&mode.id)
    }

    pub(super) fn has_mode(&self, id: &str) -> bool {
        self.settings.modes.iter().any(|mode| mode.id == id)
    }

    pub(super) fn offers(&self, option: &str, value: &str) -> bool {
        self.settings
            .options
            .iter()
            .any(|o| o.id == option && o.values.iter().any(|v| v.id == value))
    }

    /// Everything worth remembering for the thread, by key.
    pub(super) fn remembered(&self) -> Vec<(String, String)> {
        let mode = self
            .settings
            .mode
            .iter()
            .map(|mode| (MODE_KEY.to_owned(), mode.clone()));
        let options = self
            .settings
            .options
            .iter()
            .map(|option| (format!("{OPTION_KEY}{}", option.id), option.value.clone()));
        mode.chain(options).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(json: serde_json::Value) -> Vec<SessionConfigOption> {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn reads_modes_from_an_option_and_keeps_the_rest() {
        let controls = Controls::new(
            None,
            Some(&options(serde_json::json!([
                {"id": "mode", "name": "Mode", "type": "select", "currentValue": "plan",
                 "options": [{"value": "default", "name": "Ask"}, {"value": "plan", "name": "Plan"}]},
                {"id": "model", "name": "Model", "category": "model", "type": "select",
                 "currentValue": "b", "options": [
                    {"group": "g", "name": "Fast", "options": [{"value": "a", "name": "A"}]},
                    {"group": "h", "name": "Smart", "options": [{"value": "b", "name": "B"}]}]},
                {"id": "web", "name": "Web", "type": "boolean", "currentValue": true},
            ]))),
        );
        let settings = &controls.settings;
        assert_eq!(settings.mode.as_deref(), Some("plan"));
        assert_eq!(settings.modes[1].preset, Some(ModePreset::Plan));
        assert_eq!(controls.supervised(), Some("default"));
        assert_eq!(settings.options.len(), 1);
        assert_eq!(settings.model(), Some("b"));
        assert_eq!(settings.options[0].values[0].group.as_deref(), Some("Fast"));
        assert!(controls.offers("model", "a"));
        assert!(!controls.offers("model", "z"));
        assert_eq!(
            controls.remembered(),
            [
                ("mode".to_owned(), "plan".to_owned()),
                ("option:model".to_owned(), "b".to_owned())
            ]
        );
    }

    #[test]
    fn reads_modes_given_the_older_way() {
        let modes: SessionModeState = serde_json::from_value(serde_json::json!({
            "currentModeId": "auto",
            "availableModes": [
                {"id": "read-only", "name": "Read Only"},
                {"id": "auto", "name": "Agent"},
                {"id": "full-access", "name": "Full Access"},
            ],
        }))
        .unwrap();
        let mut controls = Controls::new(Some(&modes), Some(&[]));
        assert_eq!(controls.supervised(), Some("read-only"));
        assert_eq!(controls.mode_option(), None);
        controls.apply(ControlChange::Mode("full-access".into()));
        assert_eq!(controls.settings.mode.as_deref(), Some("full-access"));
        assert_eq!(
            controls.settings.modes[2].preset,
            Some(ModePreset::FullAccess)
        );
    }
}
