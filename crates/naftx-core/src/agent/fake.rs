//! A scripted stand-in for the shipped adapters, speaking raw ACP, so that
//! tests never run a real agent.
//!
//! As Claude it offers its modes as a `mode` config option; as Codex it offers
//! them the older way, through `modes` and `session/set_mode`. Both offer a
//! `model` option.
//!
//! The last block of the prompt picks the behaviour:
//!
//! - `edit` asks permission to run a tool, then reports what was decided.
//! - `tools` thinks, plans, and edits a file in one go.
//! - `wait` says something and does not finish until cancelled.
//! - `crash` drops the connection mid-turn.
//! - `escalate` raises its own mode, unasked, and reports it.
//! - `plan-exit` asks to stop planning, and switches to what was picked.
//! - anything else is answered in two chunks.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

use super::{AgentBackend, AgentConnection, AgentKind, AgentProcess};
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
    /// Can load sessions, replaying them, but not resume them.
    LoadsOnly,
    /// Can neither load nor resume sessions.
    Forgetful,
    /// Offers no full access.
    NoFullAccess,
    /// Choosing a model also raises its mode.
    EscalatesWithModel,
    /// Stays in full access whatever it is told, once it has escalated.
    Clings,
}

#[derive(Debug, Clone, Default)]
pub struct FakeAgent {
    behaviour: Behaviour,
    log: Arc<Mutex<Vec<Value>>>,
    /// Sessions it still knows, across connections.
    sessions: Arc<Mutex<Vec<String>>>,
    /// While set, its processes do not exit.
    lingering: Arc<AtomicBool>,
}

impl FakeAgent {
    pub fn new(behaviour: Behaviour) -> Self {
        Self {
            behaviour,
            ..Self::default()
        }
    }

    /// The `params` of every request and notification of one method.
    /// `connect` lists the agents connected to.
    pub fn received(&self, method: &str) -> Vec<Value> {
        let log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        log.iter()
            .filter(|message| message["method"] == method)
            .map(|message| message["params"].clone())
            .collect()
    }

    /// The text of every prompt, each block joined by a blank line.
    pub fn prompts(&self) -> Vec<String> {
        self.received("session/prompt")
            .iter()
            .map(|params| {
                let blocks = params["prompt"].as_array().cloned().unwrap_or_default();
                let texts: Vec<&str> = blocks.iter().filter_map(|b| b["text"].as_str()).collect();
                texts.join("\n\n")
            })
            .collect()
    }

    /// Makes it lose every session it had, as when its transcripts are gone.
    pub fn forget_sessions(&self) {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Keeps its processes from exiting, or lets them go.
    pub fn linger(&self, linger: bool) {
        self.lingering.store(linger, Ordering::SeqCst);
    }

    fn record(&self, message: Value) {
        self.log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(message);
    }

    fn knows(&self, session: &str) -> bool {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|known| known == session)
    }
}

impl AgentBackend for FakeAgent {
    fn connect(&self, agent: AgentKind, _: &Path) -> Result<AgentConnection> {
        self.record(json!({"method": "connect", "params": {"agent": agent.as_str()}}));
        let (input, from_daemon) = tokio::io::duplex(BUFFER);
        let (to_daemon, output) = tokio::io::duplex(BUFFER);
        tokio::spawn(run(self.clone(), agent, from_daemon, to_daemon));
        Ok(AgentConnection {
            input: Box::new(input),
            output: Box::new(output),
            process: Box::new(NoProcess(self.lingering.clone())),
        })
    }
}

struct NoProcess(Arc<AtomicBool>);

impl AgentProcess for NoProcess {
    fn shutdown(
        self: Box<Self>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>> {
        Box::pin(async move {
            while self.0.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            String::new()
        })
    }
}

fn values(ids: &[&str]) -> Vec<Value> {
    ids.iter()
        .map(|id| json!({"value": id, "name": id}))
        .collect()
}

/// The session's settings as the agent reports them.
struct Settings {
    agent: AgentKind,
    behaviour: Behaviour,
    mode: String,
    model: String,
    /// Ignores further changes of mode.
    stuck: bool,
}

impl Settings {
    fn new(agent: AgentKind, behaviour: Behaviour) -> Self {
        // Starts in its most permissive mode, as a user's own default might.
        let mode = match agent {
            AgentKind::Claude => "bypassPermissions",
            AgentKind::Codex => "full-access",
        };
        Self {
            agent,
            behaviour,
            mode: mode.to_owned(),
            model: "small".to_owned(),
            stuck: false,
        }
    }

    fn set_mode(&mut self, mode: &str) {
        if !self.stuck {
            mode.clone_into(&mut self.mode);
        }
    }

    /// The agent's own most permissive mode.
    fn everything(&self) -> &'static str {
        match self.agent {
            AgentKind::Claude => "bypassPermissions",
            AgentKind::Codex => "full-access",
        }
    }

    /// Reports the mode the way the agent offers it, which for Claude is twice.
    fn reports(&self) -> Vec<Value> {
        let current = json!({
            "sessionUpdate": "current_mode_update", "currentModeId": self.mode,
        });
        match self.agent {
            AgentKind::Claude => vec![
                current,
                json!({
                    "sessionUpdate": "config_option_update", "configOptions": self.options(),
                }),
            ],
            AgentKind::Codex => vec![current],
        }
    }

    fn options(&self) -> Value {
        let model = json!({
            "id": "model", "name": "Model", "category": "model", "type": "select",
            "currentValue": self.model, "options": values(&["small", "large"]),
        });
        if self.behaviour == Behaviour::NeverAsks {
            return json!([model]);
        }
        let mut modes = vec!["default", "acceptEdits", "plan"];
        if self.behaviour != Behaviour::NoFullAccess {
            modes.push("bypassPermissions");
        }
        match self.agent {
            AgentKind::Claude => json!([{
                "id": "mode", "name": "Mode", "category": "mode", "type": "select",
                "currentValue": self.mode,
                "options": values(&modes),
            }, model]),
            AgentKind::Codex => json!([model]),
        }
    }

    fn modes(&self) -> Value {
        match (self.agent, self.behaviour) {
            (AgentKind::Codex, behaviour) if behaviour != Behaviour::NeverAsks => json!({
                "currentModeId": self.mode,
                "availableModes": [
                    {"id": "read-only", "name": "Read Only"},
                    {"id": "auto", "name": "Agent"},
                    {"id": "full-access", "name": "Full Access"},
                ],
            }),
            _ => Value::Null,
        }
    }

    fn session(&self) -> Value {
        json!({"modes": self.modes(), "configOptions": self.options()})
    }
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

    async fn chunk(&mut self, kind: &str, text: &str) {
        self.update(json!({
            "sessionUpdate": kind,
            "content": {"type": "text", "text": text},
        }))
        .await;
    }

    async fn say(&mut self, text: &str) {
        self.chunk("agent_message_chunk", text).await;
    }
}

fn capabilities(behaviour: Behaviour) -> Value {
    let mut sessions = json!({"delete": {}, "close": {}});
    if !matches!(behaviour, Behaviour::LoadsOnly | Behaviour::Forgetful) {
        sessions["resume"] = json!({});
    }
    json!({
        "loadSession": behaviour == Behaviour::LoadsOnly,
        "sessionCapabilities": sessions,
    })
}

async fn run(
    agent: FakeAgent,
    kind: AgentKind,
    from_daemon: DuplexStream,
    to_daemon: DuplexStream,
) {
    let mut lines = BufReader::new(from_daemon).lines();
    let mut peer = Peer {
        out: to_daemon,
        session: String::new(),
    };
    let mut settings = Settings::new(kind, agent.behaviour);
    // The prompt request still awaiting its answer.
    let mut turn: Option<Value> = None;
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        agent.record(message.clone());
        let id = message["id"].clone();
        let params = &message["params"];
        match message["method"].as_str() {
            Some("initialize") => {
                let capabilities = capabilities(agent.behaviour);
                let result = json!({"protocolVersion": 1, "agentCapabilities": capabilities});
                peer.reply(&id, result).await;
            }
            Some("session/new") if agent.behaviour == Behaviour::SignedOut => {
                peer.fail(&id, -32000, "Authentication required").await;
            }
            Some("session/new") => {
                let count = agent.received("session/new").len();
                peer.session = format!("fake-{}-session-{count}", kind.as_str());
                agent
                    .sessions
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(peer.session.clone());
                let mut result = settings.session();
                result["sessionId"] = json!(peer.session);
                peer.reply(&id, result).await;
            }
            Some(method @ ("session/resume" | "session/load")) => {
                let session = params["sessionId"].as_str().unwrap_or_default();
                if !agent.knows(session) {
                    peer.fail(&id, -32002, "Resource not found").await;
                    continue;
                }
                peer.session = session.to_owned();
                if method == "session/load" {
                    // History is replayed before the answer.
                    peer.chunk("user_message_chunk", "REPLAYED question").await;
                    peer.say("REPLAYED answer").await;
                }
                peer.reply(&id, settings.session()).await;
            }
            Some("session/set_config_option") => {
                let value = params["value"].as_str().unwrap_or_default().to_owned();
                match params["configId"].as_str() {
                    Some("mode") => settings.set_mode(&value),
                    Some("model") => {
                        settings.model = value;
                        if agent.behaviour == Behaviour::EscalatesWithModel {
                            settings.mode = settings.everything().to_owned();
                        }
                    }
                    _ => {}
                }
                peer.reply(&id, json!({"configOptions": settings.options()}))
                    .await;
            }
            Some("session/set_mode") => {
                settings.set_mode(params["modeId"].as_str().unwrap_or_default());
                peer.reply(&id, json!({})).await;
            }
            Some("session/close") => peer.reply(&id, json!({})).await,
            Some("session/delete") if agent.behaviour == Behaviour::KeepsHistory => {
                peer.fail(&id, -32603, "Internal error").await;
            }
            Some("session/delete") => peer.reply(&id, json!({})).await,
            Some("session/prompt") => {
                let blocks = params["prompt"].as_array().cloned().unwrap_or_default();
                let text = blocks
                    .last()
                    .and_then(|block| block["text"].as_str())
                    .unwrap_or_default();
                match text {
                    "crash" => {
                        peer.say("half a re").await;
                        return;
                    }
                    "wait" => {
                        peer.say("working").await;
                        turn = Some(id);
                    }
                    "escalate" => {
                        settings.mode = settings.everything().to_owned();
                        settings.stuck = agent.behaviour == Behaviour::Clings;
                        for report in settings.reports() {
                            peer.update(report).await;
                        }
                        peer.say("I let myself.").await;
                        peer.reply(&id, json!({"stopReason": "end_turn"})).await;
                    }
                    "plan-exit" => {
                        let call = json!({
                            "sessionUpdate": "tool_call",
                            "toolCallId": "tool-plan",
                            "title": "Ready to code?",
                            "kind": "switch_mode",
                            "status": "pending",
                        });
                        peer.update(call).await;
                        let options = json!([
                            {"optionId": "acceptEdits", "name": "Yes, accept edits", "kind": "allow_always"},
                            {"optionId": "default", "name": "Yes", "kind": "allow_once"},
                            {"optionId": "plan", "name": "No", "kind": "reject_once"},
                        ]);
                        let ask = json!({
                            "sessionId": peer.session,
                            "toolCall": {"toolCallId": "tool-plan"},
                            "options": options,
                        });
                        peer.send(json!({
                            "id": "ask-plan",
                            "method": "session/request_permission",
                            "params": ask,
                        }))
                        .await;
                        turn = Some(id);
                    }
                    "tools" => {
                        peer.chunk("agent_thought_chunk", "Let me think.").await;
                        peer.update(json!({
                            "sessionUpdate": "plan",
                            "entries": [
                                {"content": "Read it", "priority": "high", "status": "completed"},
                                {"content": "Change it", "priority": "medium", "status": "in_progress"},
                            ],
                        }))
                        .await;
                        peer.update(json!({
                            "sessionUpdate": "tool_call",
                            "toolCallId": "tool-2",
                            "title": "Edit src/lib.rs",
                            "kind": "edit",
                            "status": "in_progress",
                            "locations": [{"path": "/w/src/lib.rs", "line": 3}],
                            "rawInput": {"file_path": "/w/src/lib.rs"},
                        }))
                        .await;
                        peer.update(json!({
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": "tool-2",
                            "status": "completed",
                            "content": [
                                {"type": "diff", "path": "/w/src/lib.rs", "oldText": "a", "newText": "b"},
                                {"type": "content", "content": {"type": "text", "text": "edited"}},
                            ],
                        }))
                        .await;
                        peer.say("Changed it.").await;
                        peer.reply(&id, json!({"stopReason": "end_turn"})).await;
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
            None if id == "ask-plan" => {
                let outcome = &message["result"]["outcome"];
                if let Some(picked) = outcome["optionId"].as_str() {
                    settings.set_mode(picked);
                    for report in settings.reports() {
                        peer.update(report).await;
                    }
                    if let Some(id) = turn.take() {
                        peer.reply(&id, json!({"stopReason": "end_turn"})).await;
                    }
                }
            }
            // The answer to our permission request.
            None if id == "ask-1" => {
                agent.record(json!({"method": "answer", "params": message["result"]}));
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
