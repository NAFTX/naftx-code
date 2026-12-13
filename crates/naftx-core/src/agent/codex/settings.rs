use super::super::{
    AgentMode, AgentOption, AgentSettings, ModePreset, OptionCategory, OptionValue,
    controls::{MODE_KEY, OPTION_KEY},
};
use crate::{CoreError, Result};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Model {
    model: String,
    display_name: String,
    description: String,
    default_reasoning_effort: String,
    supported_reasoning_efforts: Vec<Effort>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    is_default: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Effort {
    reasoning_effort: String,
    description: String,
}

fn choice(id: &str, name: &str, description: &str) -> OptionValue {
    OptionValue {
        id: id.into(),
        name: name.into(),
        description: Some(description.into()),
        group: None,
    }
}

pub(super) struct Catalog {
    pub models: Vec<Model>,
    pub plan: bool,
}

// Thread requests use kebab-case sandbox names, turns use tagged policies.
pub(super) fn permissions(mode: &str) -> (&'static str, &'static str, &'static str) {
    match mode {
        "full-access" => ("never", "danger-full-access", "dangerFullAccess"),
        "auto" => ("on-request", "workspace-write", "workspaceWrite"),
        "plan" => ("untrusted", "read-only", "readOnly"),
        _ => ("untrusted", "workspace-write", "workspaceWrite"),
    }
}

impl Catalog {
    pub fn requested_mode(&self, saved: &[(String, String)]) -> &'static str {
        match saved
            .iter()
            .find(|(k, _)| k == MODE_KEY)
            .map(|(_, v)| v.as_str())
        {
            Some("plan") if self.plan => "plan",
            Some("full-access") => "full-access",
            Some("auto") => "auto",
            _ => "read-only",
        }
    }

    pub fn initial(
        &self,
        thread: &Value,
        mode: &str,
        saved: &[(String, String)],
    ) -> Result<AgentSettings> {
        let mut modes = vec![
            (
                "read-only",
                "Supervised",
                "Ask before untrusted commands. Codex may allow safe commands and workspace edits.",
            ),
            (
                "auto",
                "Auto-accept edits",
                "Allow workspace edits and sandboxed commands. Ask on escalation.",
            ),
            (
                "full-access",
                "Full access",
                "No sandbox or approval prompts.",
            ),
        ];
        if self.plan {
            modes.push(("plan", "Plan", "Plan the work in a read-only sandbox."));
        }
        let mut settings = AgentSettings {
            mode: Some(mode.into()),
            modes: modes
                .into_iter()
                .map(|(id, name, description)| AgentMode {
                    id: id.into(),
                    name: name.into(),
                    description: Some(description.into()),
                    preset: ModePreset::of(id),
                })
                .collect(),
            options: vec![],
        };
        let models: Vec<_> = self.models.iter().filter(|m| !m.hidden).collect();
        let current = models
            .iter()
            .find(|m| thread["model"] == m.model)
            .or_else(|| models.iter().find(|m| m.is_default))
            .or_else(|| models.first())
            .ok_or_else(|| {
                CoreError::Agent(
                    "Codex offered no models. Check your account with `codex login`.".into(),
                )
            })?;
        settings.options.push(AgentOption {
            id: "model".into(),
            name: "Model".into(),
            description: None,
            category: OptionCategory::Model,
            value: current.model.clone(),
            values: models
                .iter()
                .map(|m| choice(&m.model, &m.display_name, &m.description))
                .collect(),
        });
        self.efforts(&mut settings, thread["reasoningEffort"].as_str());
        // Restore the model first, since it determines which efforts are valid.
        for key in ["option:model", "option:thought_level"] {
            if let Some((_, value)) = saved.iter().find(|(k, _)| k == key) {
                let _ = self.change(&mut settings, key.strip_prefix(OPTION_KEY), value);
            }
        }
        Ok(settings)
    }

    fn efforts(&self, settings: &mut AgentSettings, preferred: Option<&str>) {
        settings.options.truncate(1);
        let Some(model) = self
            .models
            .iter()
            .find(|m| Some(m.model.as_str()) == settings.model())
        else {
            return;
        };
        let values: Vec<_> = model
            .supported_reasoning_efforts
            .iter()
            .map(|e| choice(&e.reasoning_effort, &e.reasoning_effort, &e.description))
            .collect();
        let Some(current) = values
            .iter()
            .find(|v| Some(v.id.as_str()) == preferred)
            .or_else(|| {
                values
                    .iter()
                    .find(|v| v.id == model.default_reasoning_effort)
            })
            .or_else(|| values.first())
        else {
            return;
        };
        settings.options.push(AgentOption {
            id: "thought_level".into(),
            name: "Reasoning effort".into(),
            description: None,
            category: OptionCategory::ThoughtLevel,
            value: current.id.clone(),
            values,
        });
    }

    pub fn change(
        &self,
        settings: &mut AgentSettings,
        option: Option<&str>,
        value: &str,
    ) -> Result<()> {
        if let Some(id) = option {
            if let Some(o) = settings
                .options
                .iter_mut()
                .find(|o| o.id == id && o.values.iter().any(|v| v.id == value))
            {
                if o.value != value {
                    o.value = value.into();
                    if id == "model" {
                        self.efforts(settings, None);
                    }
                }
                return Ok(());
            }
        } else if settings.modes.iter().any(|m| m.id == value) {
            settings.mode = Some(value.into());
            return Ok(());
        }
        Err(CoreError::Invalid(format!(
            "Codex does not offer `{value}` for {}",
            option.unwrap_or("mode")
        )))
    }

    pub fn turn(&self, thread: &str, blocks: Vec<String>, settings: &AgentSettings) -> Value {
        let mode = settings.mode.as_deref();
        let (policy, _, sandbox) = permissions(mode.unwrap_or("read-only"));
        let input: Vec<_> = blocks
            .into_iter()
            .map(|text| json!({"type":"text","text":text,"text_elements":[]}))
            .collect();
        let effort = settings
            .options
            .iter()
            .find(|o| o.id == "thought_level")
            .map(|o| &o.value);
        let mut params = json!({
            "threadId": thread, "input": input,
            "approvalPolicy": policy, "approvalsReviewer": "user",
            "sandboxPolicy": {"type": sandbox},
            "model": settings.model(), "effort": effort
        });
        if self.plan {
            params["collaborationMode"] = json!({
                "mode": if mode == Some("plan") { "plan" } else { "default" },
                "settings": {
                    "model": settings.model(), "reasoning_effort": effort,
                    "developer_instructions": null
                }
            });
        }
        params
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handoff_is_a_verbatim_separate_item() {
        let catalog = Catalog {
            models: vec![],
            plan: false,
        };
        let handoff = "=== begin 47f309 ===\nold message\n=== end 47f309 ===\n";
        let params = catalog.turn(
            "thread",
            vec![handoff.into(), "next".into()],
            &AgentSettings::default(),
        );
        assert_eq!(params["input"][0]["text"], handoff);
        assert_eq!(params["input"][1]["text"], "next");
    }
}
