//! Newline-delimited JSON-RPC, app-server v2 (openai/codex rust-v0.177.4).
//! There is no protocol version negotiation. Validate required response fields
//! and the effective permission settings before exposing a session.
use super::super::AgentKind;
use crate::{CoreError, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};

pub(super) type Input = Box<dyn AsyncWrite + Send + Unpin>;
pub(super) type Output = Box<dyn AsyncRead + Send + Unpin>;

#[derive(Deserialize)]
pub(super) struct Message {
    #[serde(default)]
    pub id: Value,
    pub method: Option<String>,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub result: Value,
    pub error: Option<Value>,
}

pub(super) fn incompatible(field: &str) -> CoreError {
    CoreError::Agent(format!(
        "Incompatible Codex app-server ({field}). Install a CLI compatible with v2, Codex 0.177.4."
    ))
}

pub(super) fn explain(error: &Value) -> String {
    let msg = error["message"].as_str().unwrap_or("Codex request failed");
    let lower = msg.to_ascii_lowercase();
    if error["code"] == 401
        || [
            "unauthorized",
            "not signed in",
            "authentication required",
            "not logged in",
            "401",
            "login required",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        AgentKind::Codex.sign_in().into()
    } else {
        msg.to_owned()
    }
}

pub(super) struct Rpc {
    input: Input,
    lines: Lines<BufReader<Output>>,
    next: u64,
}

impl Rpc {
    pub fn new(input: Input, output: Output) -> Self {
        Self {
            input,
            lines: BufReader::new(output).lines(),
            next: 0,
        }
    }

    pub async fn send(&mut self, message: Value) -> Result<()> {
        self.input
            .write_all(format!("{message}\n").as_bytes())
            .await
            .map_err(|_| incompatible("closed stdin"))?;
        self.input
            .flush()
            .await
            .map_err(|_| incompatible("closed stdin"))
    }

    pub async fn read(&mut self) -> Result<Message> {
        let line = self
            .lines
            .next_line()
            .await
            .map_err(|_| incompatible("stdout"))?
            .ok_or_else(|| incompatible("server exited"))?;
        serde_json::from_str(&line).map_err(|_| incompatible("invalid JSON-RPC message"))
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        self.next += 1;
        self.send(json!({"id":self.next,"method":method,"params":params}))
            .await?;
        Ok(self.next)
    }

    pub async fn unsupported(&mut self, id: Value) -> Result<()> {
        self.send(
            json!({"id":id,"error":{"code":-32601,"message":"Unsupported Codex server request"}}),
        )
        .await
    }

    // Startup and deletion are serial. Ignore replayed history and refuse any
    // server requests until there is a live turn and a person can answer.
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Message> {
        let opening = matches!(method, "thread/start" | "thread/resume");
        let cwd = params["cwd"].as_str().map(std::path::PathBuf::from);
        let id = self.request(method, params).await?;
        loop {
            let msg = self.read().await?;
            if let Some(notification) = &msg.method {
                // A settings echo can arrive before thread/start or resume
                // returns. Never discard an escalation as replayed history.
                if opening
                    && let Some(cwd) = &cwd
                    && (notification.starts_with("thread/") || notification.starts_with("turn/"))
                {
                    super::permissions::check(&msg.params, "read-only", cwd)?;
                }
                if !msg.id.is_null() {
                    self.unsupported(msg.id).await?;
                }
            } else if msg.id == id {
                return Ok(msg);
            }
        }
    }

    pub async fn required(&mut self, method: &str, params: Value) -> Result<Value> {
        let reply = self.call(method, params).await?;
        match reply.error {
            Some(err) if err["code"] == -32601 => Err(incompatible(method)),
            Some(err) => Err(CoreError::Agent(explain(&err))),
            None if reply.result.is_object() => Ok(reply.result),
            None => Err(incompatible(method)),
        }
    }

    pub async fn initialize(&mut self) -> Result<()> {
        let init = self
            .required(
                "initialize",
                json!({
                    "clientInfo":{"name":"naftx","version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"experimentalApi":true}
                }),
            )
            .await?;
        if !init["userAgent"].is_string() {
            return Err(incompatible("initialize.userAgent"));
        }
        self.send(json!({"method":"initialized"})).await
    }
}
