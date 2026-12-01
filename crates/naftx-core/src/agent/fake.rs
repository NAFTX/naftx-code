//! A scripted stand-in for the Claude adapter, speaking raw ACP, so that tests
//! never run a real agent.
//!
//! The prompt text picks the behaviour:
//!
//! - `edit` asks permission to run a tool, then reports what was decided.
//! - `wait` says something and does not finish until cancelled.
//! - `crash` drops the connection mid-turn.
//! - anything else is answered in two chunks.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

use super::{AgentBackend, AgentConnection, AgentProcess};
use crate::Result;

const BUFFER: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Behaviour {
    #[default]
    Normal,
    SignedOut,
    /// Offers no mode in which it would ask before acting.
    NeverAsks,
    /// Refuses to delete its history.
    KeepsHistory,
}

#[derive(Debug, Clone, Default)]
pub struct FakeAgent {
    behaviour: Behaviour,
    log: Arc<Mutex<Vec<Value>>>,
}

impl FakeAgent {
    pub fn new(behaviour: Behaviour) -> Self {
        Self {
            behaviour,
            log: Arc::default(),
        }
    }

    /// The `params` of every request and notification of one method.
    pub fn received(&self, method: &str) -> Vec<Value> {
        let log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        log.iter()
            .filter(|message| message["method"] == method)
            .map(|message| message["params"].clone())
            .collect()
    }
}

impl AgentBackend for FakeAgent {
    fn connect(&self, _: &Path) -> Result<AgentConnection> {
        let (input, from_daemon) = tokio::io::duplex(BUFFER);
        let (to_daemon, output) = tokio::io::duplex(BUFFER);
        tokio::spawn(run(self.clone(), from_daemon, to_daemon));
        Ok(AgentConnection {
            input: Box::new(input),
            output: Box::new(output),
            process: Box::new(NoProcess),
        })
    }
}

struct NoProcess;

impl AgentProcess for NoProcess {
    fn shutdown(
        self: Box<Self>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>> {
        Box::pin(async { String::new() })
    }
}

fn mode(current: &str) -> Value {
    let values = |ids: &[&str]| -> Vec<Value> {
        ids.iter()
            .map(|id| json!({"value": id, "name": id}))
            .collect()
    };
    json!([{
        "id": "mode",
        "name": "Mode",
        "type": "select",
        "currentValue": current,
        "options": values(&["default", "auto"]),
    }])
}

struct Peer {
    out: DuplexStream,
    session: String,
}

impl Peer {
    async fn send(&mut self, mut message: Value) {
        message["jsonrpc"] = json!("2.0");
        let line = format!("{message}\n");
        let _ = self.out.write_all(line.as_bytes()).await;
    }

    async fn reply(&mut self, id: &Value, result: Value) {
        self.send(json!({"id": id, "result": result})).await;
    }

    async fn fail(&mut self, id: &Value, code: i32, message: &str) {
        let error = json!({"code": code, "message": message});
        self.send(json!({"id": id, "error": error})).await;
    }

    async fn update(&mut self, update: Value) {
        let params = json!({"sessionId": self.session, "update": update});
        self.send(json!({"method": "session/update", "params": params}))
            .await;
    }

    async fn say(&mut self, text: &str) {
        self.update(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": text},
        }))
        .await;
    }
}

async fn run(agent: FakeAgent, from_daemon: DuplexStream, to_daemon: DuplexStream) {
    let mut lines = BufReader::new(from_daemon).lines();
    let mut peer = Peer {
        out: to_daemon,
        session: String::new(),
    };
    // The prompt request still awaiting its answer.
    let mut turn: Option<Value> = None;
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        agent
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(message.clone());
        let id = message["id"].clone();
        let params = &message["params"];
        match message["method"].as_str() {
            Some("initialize") => {
                let capabilities = json!({"sessionCapabilities": {"delete": {}}});
                let result = json!({"protocolVersion": 1, "agentCapabilities": capabilities});
                peer.reply(&id, result).await;
            }
            Some("session/new") if agent.behaviour == Behaviour::SignedOut => {
                peer.fail(&id, -32000, "Authentication required").await;
            }
            Some("session/new") => {
                let count = agent.received("session/new").len();
                peer.session = format!("fake-session-{count}");
                let options = match agent.behaviour {
                    Behaviour::NeverAsks => json!([]),
                    _ => mode("auto"),
                };
                let result = json!({"sessionId": peer.session, "configOptions": options});
                peer.reply(&id, result).await;
            }
            Some("session/set_config_option") => {
                let value = params["value"].as_str().unwrap_or_default().to_owned();
                peer.reply(&id, json!({"configOptions": mode(&value)}))
                    .await;
            }
            Some("session/delete") if agent.behaviour == Behaviour::KeepsHistory => {
                peer.fail(&id, -32603, "Internal error").await;
            }
            Some("session/delete") => peer.reply(&id, json!({})).await,
            Some("session/prompt") => {
                let text = params["prompt"][0]["text"].as_str().unwrap_or_default();
                match text {
                    "crash" => {
                        peer.say("half a re").await;
                        return;
                    }
                    "wait" => {
                        peer.say("working").await;
                        turn = Some(id);
                    }
                    "edit" => {
                        peer.say("I will edit.").await;
                        let call = json!({
                            "toolCallId": "tool-1",
                            "title": "Write notes.txt",
                            "status": "pending",
                            "rawInput": {"command": "echo hi > notes.txt"},
                        });
                        let mut started = call.clone();
                        started["sessionUpdate"] = json!("tool_call");
                        peer.update(started).await;
                        let options = json!([
                            {"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                            {"optionId": "no", "name": "Reject", "kind": "reject_once"},
                        ]);
                        let ask = json!({
                            "sessionId": peer.session,
                            "toolCall": {"toolCallId": "tool-1"},
                            "options": options,
                        });
                        peer.send(json!({
                            "id": "ask-1",
                            "method": "session/request_permission",
                            "params": ask,
                        }))
                        .await;
                        turn = Some(id);
                    }
                    _ => {
                        peer.say("Hello, ").await;
                        peer.say("world.").await;
                        peer.reply(&id, json!({"stopReason": "end_turn"})).await;
                    }
                }
            }
            Some("session/cancel") => {
                if let Some(id) = turn.take() {
                    peer.reply(&id, json!({"stopReason": "cancelled"})).await;
                }
            }
            Some(_) => peer.fail(&id, -32601, "Method not found").await,
            // The answer to our permission request.
            None if id == "ask-1" => {
                agent
                    .log
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(json!({"method": "answer", "params": message["result"]}));
                let outcome = &message["result"]["outcome"];
                // A cancelled request is settled by the cancel notification.
                if outcome["outcome"] == "selected" {
                    let allowed = outcome["optionId"] == "yes";
                    peer.update(json!({
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "tool-1",
                        "status": if allowed { "completed" } else { "failed" },
                    }))
                    .await;
                    peer.say(if allowed { "Done." } else { "Left alone." })
                        .await;
                    if let Some(id) = turn.take() {
                        peer.reply(&id, json!({"stopReason": "end_turn"})).await;
                    }
                }
            }
            None => {}
        }
    }
}
