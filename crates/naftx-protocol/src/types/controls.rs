//! Which agent a thread uses, and the modes and options of its session.

use serde::{Deserialize, Serialize};

/// An agent NAFTX drives over stdio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Claude,
    Codex,
}

/// What a mode means, for modes NAFTX recognizes. `supervised`,
/// `auto_accept_edits` and `full_access` are permission levels, shown as
/// "Supervised", "Auto-accept edits" and "Full access"; `plan` is a way of
/// working in which the agent plans without changing anything. New sessions
/// start supervised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModePreset {
    Supervised,
    AutoAcceptEdits,
    FullAccess,
    Plan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMode {
    /// The agent's own id, to pass to [`SetMode`].
    pub id: String,
    /// The agent's own name for it.
    pub name: String,
    pub description: Option<String>,
    /// `None` for modes NAFTX does not recognize.
    pub preset: Option<ModePreset>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionCategory {
    Model,
    ModelConfig,
    ThoughtLevel,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionValue {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// The heading the agent lists it under, if any.
    pub group: Option<String>,
}

/// A choice the agent offers for the session, such as its model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOption {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub category: OptionCategory,
    /// The id of the current value.
    pub value: String,
    pub values: Vec<OptionValue>,
}

/// The session's modes and options, and which are in effect.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSettings {
    pub modes: Vec<AgentMode>,
    /// The id of the current mode.
    pub mode: Option<String>,
    pub options: Vec<AgentOption>,
}

/// `PUT /api/sessions/{session}/mode`. The thread keeps the choice for its
/// later sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetMode {
    pub mode_id: String,
}

/// `PUT /api/sessions/{session}/options`. The thread keeps the choice for its
/// later sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetOption {
    pub option_id: String,
    /// The id of one of the option's values.
    pub value: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_a_stable_json_shape() {
        let settings = AgentSettings {
            modes: vec![AgentMode {
                id: "acceptEdits".into(),
                name: "Accept Edits".into(),
                description: None,
                preset: Some(ModePreset::AutoAcceptEdits),
            }],
            mode: Some("acceptEdits".into()),
            options: vec![AgentOption {
                id: "model".into(),
                name: "Model".into(),
                description: None,
                category: OptionCategory::Model,
                value: "opus".into(),
                values: vec![OptionValue {
                    id: "opus".into(),
                    name: "Opus".into(),
                    description: None,
                    group: None,
                }],
            }],
        };
        assert_eq!(
            serde_json::to_value(&settings).unwrap(),
            serde_json::json!({
                "modes": [{"id": "acceptEdits", "name": "Accept Edits", "description": null,
                           "preset": "auto_accept_edits"}],
                "mode": "acceptEdits",
                "options": [{"id": "model", "name": "Model", "description": null,
                             "category": "model", "value": "opus",
                             "values": [{"id": "opus", "name": "Opus", "description": null,
                                         "group": null}]}],
            })
        );
        assert_eq!(
            serde_json::to_string(&Provider::Codex).unwrap(),
            r#""codex""#
        );
        assert_eq!(
            serde_json::to_string(&SetOption {
                option_id: "model".into(),
                value: "opus".into()
            })
            .unwrap(),
            r#"{"option_id":"model","value":"opus"}"#
        );
    }
}
