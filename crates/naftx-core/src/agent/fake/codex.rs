use super::{Behaviour, DuplexStream, FakeAgent, Peer, PoisonError, Value, json};
use tokio::io::{BufReader, Lines};

impl Peer {
    async fn notify(&mut self, method: &str, mut params: Value) {
        params["threadId"] = json!(self.session);
        if params["turn"].is_null() {
            params["turnId"] = json!("t");
        }
        self.send(json!({"method":method,"params":params})).await;
    }

    async fn finish(&mut self, status: &str) {
        self.notify("turn/completed", json!({"turn":{"id":"t","status":status}}))
            .await;
    }

    async fn prompt(&mut self, text: &str) {
        match text {
            "escalate" => {
                self.notify(
                    "thread/settings/updated",
                    json!({"threadSettings":{
                        "approvalPolicy":"never",
                        "sandboxPolicy":{"type":"dangerFullAccess"}
                    }}),
                )
                .await;
            }
            "lower-mode" => {
                self.notify(
                    "thread/settings/updated",
                    json!({"threadSettings":{"approvalPolicy":"untrusted","sandboxPolicy":{"type":"workspaceWrite"}}}),
                )
                .await;
            }
            "unsafe-reviewer" => {
                self.notify(
                    "thread/settings/updated",
                    json!({"threadSettings":{"approvalsReviewer":"auto_review"}}),
                )
                .await;
                return;
            }
            "wait" => {
                self.notify(
                    "item/agentMessage/delta",
                    json!({"itemId":"m","delta":"working"}),
                )
                .await;
                return;
            }
            "tools" | "command" | "file" => {
                self.notify(
                    "item/reasoning/summaryTextDelta",
                    json!({"itemId":"r","delta":"Thinking"}),
                )
                .await;
                self.notify(
                    "turn/plan/updated",
                    json!({"plan":[{"step":"Edit","status":"inProgress"}]}),
                )
                .await;
                let command = json!({"id":"c","type":"commandExecution","command":"cargo check","status":"inProgress","commandActions":[{"path":"Cargo.toml"}]});
                let file = json!({"id":"f","type":"fileChange","changes":[{"path":"lib.rs","kind":{"type":"update"},"diff":"@@ -1 +1 @@\n-old\n+new\n"}]});
                if text != "tools" {
                    let (method, item) = if text == "file" {
                        ("item/fileChange/requestApproval", file)
                    } else {
                        ("item/commandExecution/requestApproval", command)
                    };
                    self.notify("item/started", json!({"item":item})).await;
                    self.send(json!({"id":"approval","method":method,"params":{"threadId":self.session,"turnId":"t","itemId":item["id"],"command":item["command"]}})).await;
                    return;
                }
                for mut item in [
                    command,
                    file,
                    json!({"type":"mcpToolCall","id":"mcp","server":"local","tool":"read","arguments":{"path":"a"}}),
                    json!({"type":"webSearch","id":"web","query":"Rust"}),
                ] {
                    self.notify("item/started", json!({"item":item})).await;
                    if item["id"] == "c" {
                        self.notify(
                            "item/commandExecution/outputDelta",
                            json!({"itemId":"c","delta":"ok"}),
                        )
                        .await;
                    }
                    item["status"] = json!("completed");
                    self.notify("item/completed", json!({"item":item})).await;
                }
            }
            _ => {
                for delta in ["Hello, ", "world."] {
                    self.notify(
                        "item/agentMessage/delta",
                        json!({"itemId":"m","delta":delta}),
                    )
                    .await;
                }
                self.notify(
                    "item/completed",
                    json!({"item":{"type":"agentMessage","id":"m","text":"Hello, world."}}),
                )
                .await;
            }
        }
        self.finish("completed").await;
    }
}

pub(super) async fn run(
    agent: FakeAgent,
    mut lines: Lines<BufReader<DuplexStream>>,
    mut peer: Peer,
) {
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            return;
        };
        agent.record(msg.clone());
        let id = &msg["id"];
        let params = &msg["params"];
        let result = match msg["method"].as_str() {
            Some("initialize") => json!({"userAgent":"naftx/0.177.4"}),
            Some("initialized") => continue,
            Some("account/read") => {
                json!({"requiresOpenaiAuth":agent.behaviour==Behaviour::SignedOut,"account":null})
            }
            Some("model/list") => {
                let data: Vec<_> = ["small", "large"]
                    .iter()
                    .map(|name| {
                        json!({
                            "model":name,"displayName":name,"description":"",
                            "defaultReasoningEffort":"low",
                            "supportedReasoningEfforts":[
                                {"reasoningEffort":"low","description":""},
                                {"reasoningEffort":"high","description":""}
                            ]
                        })
                    })
                    .collect();
                json!({"data":data})
            }
            Some("collaborationMode/list") => json!({"data":[{"mode":"plan"}]}),
            Some("thread/start" | "thread/resume") => {
                if let Some(session) = params["threadId"].as_str() {
                    if !agent.knows(session) {
                        peer.fail(id, -32602, "missing").await;
                        continue;
                    }
                    peer.session = session.into();
                } else {
                    peer.session = format!("codex-{}", agent.received("thread/start").len());
                    agent
                        .sessions
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(peer.session.clone());
                }
                if agent.behaviour == Behaviour::NoFullAccess {
                    peer.reply(id, json!({"thread":{"id":peer.session},"approvalPolicy":"untrusted","approvalsReviewer":"user","sandbox":{"type":"workspaceWrite"},"model":"small"})).await;
                    continue;
                }
                let sandbox = match params["sandbox"].as_str() {
                    Some("danger-full-access") => "dangerFullAccess",
                    Some("read-only") => "readOnly",
                    Some("workspace-write") => "workspaceWrite",
                    _ => panic!("missing or unknown sandbox"),
                };
                let policy = if agent.behaviour == Behaviour::NeverAsks {
                    "never"
                } else {
                    params["approvalPolicy"].as_str().unwrap()
                };
                json!({"thread":{"id":peer.session},"approvalPolicy":policy,"approvalsReviewer":"user","sandbox":{"type":sandbox},"model":"small"})
            }
            Some("thread/delete") => json!({}),
            Some("turn/start") => {
                peer.notify("turn/started", json!({"turn":{"id":"t"}}))
                    .await;
                peer.reply(id, json!({"turn":{"id":"t"}})).await;
                let input = params["input"]
                    .as_array()
                    .and_then(|a| a.last())
                    .and_then(|b| b["text"].as_str())
                    .unwrap_or_default();
                peer.prompt(input).await;
                continue;
            }
            Some("turn/interrupt") => {
                peer.reply(id, json!({})).await;
                peer.finish("interrupted").await;
                continue;
            }
            None if id == "approval" => {
                agent.record(json!({"method":"decision","params":msg["result"]}));
                if msg["result"]["decision"] != "cancel" {
                    peer.finish("completed").await;
                }
                continue;
            }
            _ => {
                peer.fail(id, -32601, "unexpected").await;
                continue;
            }
        };
        peer.reply(id, result).await;
    }
}
