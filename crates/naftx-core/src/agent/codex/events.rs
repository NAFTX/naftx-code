use super::super::turn::{
    MAX_CONTENT_CHARS, MAX_CONTENT_ITEMS, MAX_DETAIL_CHARS, MAX_LOCATIONS, MAX_TITLE_CHARS, Shared,
    shorten, summarize_input,
};
use super::super::{
    AgentChange, ChoiceKind, PermissionChoice, PermissionPrompt, PlanEntry, PlanPriority,
    PlanStatus, ToolActivity, ToolContent, ToolKind, ToolLocation, ToolStatus,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use tokio::sync::mpsc::UnboundedSender;

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}
fn location(path: &str) -> ToolLocation {
    ToolLocation {
        path: path.into(),
        line: None,
    }
}

fn diff(change: &Value) -> ToolContent {
    let path = text(&change["path"]).to_owned();
    let patch = text(&change["diff"]);
    // Codex sends whole file contents on add/delete, unified hunks on update.
    let (old_text, new_text) = match text(&change["kind"]["type"]) {
        "add" => (None, shorten(patch, MAX_CONTENT_CHARS)),
        "delete" => (Some(shorten(patch, MAX_CONTENT_CHARS)), String::new()),
        _ => {
            let mut before = String::new();
            let mut after = String::new();
            for line in patch.split_inclusive('\n') {
                if let Some(line) = line.strip_prefix('-') {
                    before.push_str(line);
                } else if let Some(line) = line.strip_prefix('+') {
                    after.push_str(line);
                } else if let Some(line) = line.strip_prefix(' ') {
                    before.push_str(line);
                    after.push_str(line);
                }
            }
            (
                Some(shorten(&before, MAX_CONTENT_CHARS)),
                shorten(&after, MAX_CONTENT_CHARS),
            )
        }
    };
    ToolContent::Diff {
        path,
        old_text,
        new_text,
    }
}

#[derive(Default)]
pub(super) struct Events {
    streamed: HashSet<String>,
    tools: HashMap<String, ToolActivity>,
    requests: HashMap<String, String>,
}

impl Events {
    pub fn approval(
        &mut self,
        shared: &Shared,
        id: Value,
        p: &Value,
        command: bool,
        tx: UnboundedSender<Value>,
    ) {
        let key = id.to_string();
        let request = uuid::Uuid::new_v4().to_string();
        self.requests.insert(key, request.clone());
        let tool = self.tools.get(text(&p["itemId"]));
        let mut detail = Vec::new();
        for field in [
            "reason",
            "command",
            "cwd",
            "grantRoot",
            "networkApprovalContext",
            "additionalPermissions",
            "stdin",
        ] {
            if !p[field].is_null() {
                detail.push(format!(
                    "{field}: {}",
                    p[field]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| p[field].to_string())
                ));
            }
        }
        if (!command || p["command"].is_null())
            && let Some(input) = tool.and_then(|t| t.input.as_ref())
        {
            detail.push(input.clone());
        }
        let choices = [
            ("accept", "Allow once", ChoiceKind::AllowOnce),
            (
                "acceptForSession",
                "Allow for session",
                ChoiceKind::AllowAlways,
            ),
            ("decline", "Reject", ChoiceKind::RejectOnce),
            ("cancel", "Reject and interrupt", ChoiceKind::RejectOnce),
        ]
        .into_iter()
        .filter(|(id, _, _)| {
            p["availableDecisions"]
                .as_array()
                .map_or(*id != "cancel", |allowed| allowed.iter().any(|a| a == id))
        })
        .map(|(id, name, kind)| PermissionChoice {
            id: id.into(),
            name: name.into(),
            kind,
        })
        .collect::<Vec<_>>();
        let answer = move |choice: Option<String>| {
            let _ = tx
                .send(json!({"id":id,"result":{"decision":choice.as_deref().unwrap_or("cancel")}}));
        };
        if choices.is_empty() {
            return answer(None);
        }
        shared.ask(
            PermissionPrompt {
                id: request,
                title: if command {
                    "Run command"
                } else {
                    "Change files"
                }
                .into(),
                detail: shorten(&detail.join("\n"), MAX_DETAIL_CHARS),
                choices,
            },
            Box::new(answer),
        );
    }

    pub fn resolved(&mut self, shared: &Shared, id: &Value) {
        if let Some(request) = self.requests.remove(&id.to_string()) {
            shared.resolved(request);
        }
    }

    pub fn update(&mut self, shared: &Shared, method: &str, p: &Value) {
        let item = &p["item"];
        let delta = text(&p["delta"]);
        let id = text(&p["itemId"]);
        let change = match method {
            "item/agentMessage/delta" | "item/plan/delta" => {
                self.streamed.insert(id.into());
                AgentChange::Text(delta.into())
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                AgentChange::Thought(delta.into())
            }
            "turn/plan/updated" => AgentChange::Plan(
                list(&p["plan"])
                    .map(|step| PlanEntry {
                        content: shorten(text(&step["step"]), MAX_TITLE_CHARS),
                        priority: PlanPriority::Medium,
                        status: match text(&step["status"]) {
                            "completed" => PlanStatus::Completed,
                            "inProgress" => PlanStatus::InProgress,
                            _ => PlanStatus::Pending,
                        },
                    })
                    .collect(),
            ),
            "item/commandExecution/outputDelta" | "item/fileChange/outputDelta" => {
                let Some(tool) = self.tools.get_mut(id) else {
                    return;
                };
                if !matches!(tool.content.last(), Some(ToolContent::Text(_))) {
                    tool.content.push(ToolContent::Text(String::new()));
                }
                if let Some(ToolContent::Text(output)) = tool.content.last_mut() {
                    if output.len() >= MAX_CONTENT_CHARS {
                        return;
                    }
                    output.push_str(&shorten(delta, MAX_CONTENT_CHARS - output.len()));
                }
                AgentChange::Tool(tool.clone())
            }
            "item/started" | "item/completed" => {
                let done = method == "item/completed";
                let id = text(&item["id"]);
                if matches!(text(&item["type"]), "agentMessage" | "plan") {
                    if !done {
                        return;
                    }
                    if !self.streamed.remove(id) && !text(&item["text"]).is_empty() {
                        shared.codex_update(AgentChange::Text(text(&item["text"]).into()));
                    }
                    AgentChange::TextCommitted
                } else {
                    let Some(mut tool) = tool(item, done) else {
                        return;
                    };
                    if done {
                        if let Some(previous) = self.tools.remove(id)
                            && tool.content.is_empty()
                        {
                            tool.content = previous.content;
                        }
                    } else {
                        self.tools.insert(id.into(), tool.clone());
                    }
                    AgentChange::Tool(tool)
                }
            }
            _ => return,
        };
        shared.codex_update(change);
    }
}

fn tool(item: &Value, done: bool) -> Option<ToolActivity> {
    let mut tool = ToolActivity::new(text(&item["id"]), "");
    tool.status = match text(&item["status"]) {
        "failed" | "declined" | "cancelled" => ToolStatus::Failed,
        _ if done => ToolStatus::Completed,
        _ => ToolStatus::Running,
    };
    match text(&item["type"]) {
        "commandExecution" => {
            tool.kind = ToolKind::Execute;
            tool.title = shorten(text(&item["command"]), MAX_TITLE_CHARS);
            tool.input = summarize_input(Some(item));
            tool.locations = list(&item["commandActions"])
                .filter_map(|a| a["path"].as_str().map(location))
                .take(MAX_LOCATIONS)
                .collect();
            if let Some(output) = item["aggregatedOutput"].as_str() {
                tool.content
                    .push(ToolContent::Text(shorten(output, MAX_CONTENT_CHARS)));
            }
        }
        "fileChange" => {
            tool.kind = ToolKind::Edit;
            let changes = &item["changes"];
            tool.locations = list(changes)
                .flat_map(|c| [c["path"].as_str(), c["kind"]["move_path"].as_str()])
                .flatten()
                .take(MAX_LOCATIONS)
                .map(location)
                .collect();
            tool.title = shorten(
                &format!(
                    "Edit {}",
                    tool.locations
                        .iter()
                        .map(|l| l.path.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                MAX_TITLE_CHARS,
            );
            tool.input = summarize_input(Some(changes));
            tool.content = list(changes).take(MAX_CONTENT_ITEMS).map(diff).collect();
        }
        "mcpToolCall" => {
            tool.title = shorten(
                &format!("{} / {}", text(&item["server"]), text(&item["tool"])),
                MAX_TITLE_CHARS,
            );
            tool.input = summarize_input(Some(&item["arguments"]));
            let result = if item["error"].is_null() {
                &item["result"]
            } else {
                &item["error"]
            };
            if !result.is_null() {
                tool.content.push(ToolContent::Text(shorten(
                    &result.to_string(),
                    MAX_CONTENT_CHARS,
                )));
            }
        }
        "webSearch" => {
            tool.kind = ToolKind::Search;
            tool.title = shorten(&format!("Search {}", text(&item["query"])), MAX_TITLE_CHARS);
            tool.input = Some(shorten(text(&item["query"]), MAX_DETAIL_CHARS));
            if !item["results"].is_null() {
                tool.content.push(ToolContent::Text(shorten(
                    &item["results"].to_string(),
                    MAX_CONTENT_CHARS,
                )));
            }
        }
        _ => return None,
    }
    Some(tool)
}
