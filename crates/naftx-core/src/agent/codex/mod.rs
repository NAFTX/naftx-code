//! Native Codex app-server driver. See rpc for the pinned wire schema.
mod events;
mod permissions;
mod rpc;
mod settings;

use super::{AgentKind, Command, Opened, Resume, Shared, TurnOutcome, controls::ControlChange};
use crate::{CoreError, Result};
use events::Events;
use rpc::{Input, Message, Output, Rpc, explain, incompatible};
use serde_json::{Value, json};
use settings::Catalog;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

pub(super) async fn delete(input: Input, output: Output, sessions: &[String]) -> Result<()> {
    let mut rpc = Rpc::new(input, output);
    rpc.initialize().await?;
    for id in sessions {
        rpc.required("thread/delete", json!({"threadId":id}))
            .await?;
    }
    Ok(())
}

async fn open(
    rpc: &mut Rpc,
    cwd: &Path,
    resume: Resume,
    shared: &Shared,
) -> Result<(Opened, Catalog)> {
    rpc.initialize().await?;
    let account = rpc
        .required("account/read", json!({"refreshToken":false}))
        .await?;
    if account["requiresOpenaiAuth"]
        .as_bool()
        .ok_or_else(|| incompatible("account/read"))?
        && account["account"].is_null()
    {
        return Err(CoreError::Agent(AgentKind::Codex.sign_in().into()));
    }
    let mut models = vec![];
    let mut cursor = Value::Null;
    loop {
        let page = rpc.required("model/list", json!({"cursor":cursor})).await?;
        models.extend(
            serde_json::from_value::<Vec<settings::Model>>(page["data"].clone())
                .map_err(|_| incompatible("model/list"))?,
        );
        cursor = page["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    let modes = rpc.call("collaborationMode/list", json!({})).await?;
    let plan = modes.result["data"]
        .as_array()
        .is_some_and(|modes| modes.iter().any(|m| m["mode"] == "plan"));
    let catalog = Catalog { models, plan };
    let mode = catalog.requested_mode(&resume.settings);
    let (policy, sandbox, _) = settings::permissions(mode);
    let params = json!({
        "cwd": cwd, "approvalPolicy": policy,
        "approvalsReviewer": "user", "sandbox": sandbox
    });
    let mut continued = None;
    if let Some(id) = resume.session {
        let mut args = params.clone();
        args["threadId"] = json!(id);
        args["excludeTurns"] = json!(true);
        let reply = rpc.call("thread/resume", args).await?;
        if reply.error.is_none() {
            if reply.result["thread"]["id"] != id {
                return Err(incompatible("resumed thread id"));
            }
            continued = Some(reply.result);
        }
    }
    let resumed = continued.is_some();
    let thread = match continued {
        Some(thread) => thread,
        None => rpc.required("thread/start", params).await?,
    };
    // A restricted server may only offer Supervised. Keep the thread choice
    // intact, but use the confirmed permissions for this session.
    let mode = if thread["approvalPolicy"] == "untrusted"
        && thread["sandbox"]["type"] == "workspaceWrite"
    {
        "read-only"
    } else {
        mode
    };
    permissions::check(&thread, mode, cwd)?;
    let (policy, _, kind) = settings::permissions(mode);
    if thread["approvalPolicy"] != policy
        || thread["approvalsReviewer"] != "user"
        || thread["sandbox"]["type"] != kind
    {
        return Err(incompatible("Codex did not confirm requested permissions"));
    }
    let id = thread["thread"]["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| incompatible("thread.id"))?;
    shared.codex_connected(catalog.initial(&thread, mode, &resume.settings)?);
    Ok((
        Opened {
            agent_session_id: id.into(),
            resumed,
        },
        catalog,
    ))
}

pub(super) async fn serve(
    input: Input,
    output: Output,
    cwd: &Path,
    resume: Resume,
    shared: Arc<Shared>,
    mut commands: UnboundedReceiver<Command>,
    opened: impl FnOnce(Result<Opened>) -> bool,
) {
    let mut rpc = Rpc::new(input, output);
    let result = tokio::select! {
        result=open(&mut rpc,cwd,resume,&shared)=>result,
        _=commands.recv()=>return,
    };
    let (session, catalog) = match result {
        Ok(pair) => pair,
        Err(err) => {
            opened(Err(err));
            return;
        }
    };
    let thread = session.agent_session_id.clone();
    if !opened(Ok(session)) {
        return;
    }
    if let Err(err) = run(&mut rpc, &thread, &shared, &mut commands, catalog, cwd).await {
        shared.finish(TurnOutcome::Failed, Some(err.to_string()));
    }
}

#[derive(Default)]
struct Turn {
    start: Option<u64>,
    id: Option<String>,
    interrupt: Option<u64>,
    events: Events,
}

impl Turn {
    fn finish(&mut self, shared: &Shared, outcome: TurnOutcome, detail: Option<String>) {
        *self = Self::default();
        shared.finish(outcome, detail);
    }

    async fn interrupt(&mut self, rpc: &mut Rpc, thread: &str) -> Result<()> {
        if let Some(id) = &self.id
            && self.interrupt.is_none()
        {
            self.interrupt = Some(
                rpc.request("turn/interrupt", json!({"threadId":thread,"turnId":id}))
                    .await?,
            );
        }
        Ok(())
    }

    async fn receive(
        &mut self,
        rpc: &mut Rpc,
        thread: &str,
        shared: &Shared,
        answers: &UnboundedSender<Value>,
        msg: Message,
        cwd: &Path,
    ) -> Result<()> {
        let Some(method) = msg.method.as_deref() else {
            if msg.id.as_u64().is_some_and(|id| self.start == Some(id)) {
                permissions::verify(shared, &msg.result, cwd)?;
            }
            self.reply(shared, msg)?;
            if shared.cancelling() {
                self.interrupt(rpc, thread).await?;
            }
            return Ok(());
        };
        let p = &msg.params;
        let ours = p["threadId"] == thread || p["thread"]["id"] == thread;
        if ours && (method.starts_with("thread/") || method.starts_with("turn/")) {
            permissions::verify(shared, p, cwd)?;
        }
        // A notification can race the turn/start response.
        if ours && method == "turn/started" && self.start.is_some() && self.id.is_none() {
            self.id = p["turn"]["id"].as_str().map(str::to_owned);
            if shared.cancelling() {
                self.interrupt(rpc, thread).await?;
            }
        }
        let active = ours
            && self
                .id
                .as_ref()
                .is_some_and(|id| p["turnId"] == *id || p["turn"]["id"] == *id);
        if !msg.id.is_null() {
            match method {
                "item/commandExecution/requestApproval" | "item/fileChange/requestApproval"
                    if active =>
                {
                    self.events.approval(
                        shared,
                        msg.id,
                        p,
                        method.contains("commandExecution"),
                        answers.clone(),
                    )
                }
                _ => rpc.unsupported(msg.id).await?,
            }
        } else if ours && method == "serverRequest/resolved" {
            self.events.resolved(shared, &p["requestId"]);
        } else if active && method == "turn/completed" {
            let completed = &p["turn"];
            let (outcome, detail) = match completed["status"].as_str() {
                Some("completed") => (TurnOutcome::Completed, None),
                Some("interrupted") => (TurnOutcome::Cancelled, None),
                Some("failed") => (TurnOutcome::Failed, Some(explain(&completed["error"]))),
                _ => return Err(incompatible("turn.status")),
            };
            self.finish(shared, outcome, detail);
        } else if active {
            self.events.update(shared, method, p);
        }
        Ok(())
    }

    fn reply(&mut self, shared: &Shared, msg: Message) -> Result<()> {
        let Some(id) = msg.id.as_u64() else {
            return Ok(());
        };
        if self.start == Some(id) {
            self.start = None;
            if let Some(error) = msg.error {
                self.finish(shared, TurnOutcome::Failed, Some(explain(&error)));
            } else {
                self.id = Some(
                    msg.result["turn"]["id"]
                        .as_str()
                        .ok_or_else(|| incompatible("turn.id"))?
                        .into(),
                );
            }
        } else if self.interrupt == Some(id)
            && let Some(error) = msg.error
        {
            return Err(CoreError::Agent(explain(&error)));
        }
        Ok(())
    }
}

async fn run(
    rpc: &mut Rpc,
    thread: &str,
    shared: &Shared,
    commands: &mut UnboundedReceiver<Command>,
    catalog: Catalog,
    cwd: &Path,
) -> Result<()> {
    let (answers, mut replies) = unbounded_channel();
    let mut turn = Turn::default();
    let change = |option: Option<&str>, value: &str| {
        let mut settings = shared.settings();
        catalog.change(&mut settings, option, value)?;
        shared.apply_controls(ControlChange::Settings(settings));
        Ok(())
    };
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(Command::Prompt(blocks)) => {
                    let params = catalog.turn(thread, blocks, &shared.settings());
                    turn.start = Some(rpc.request("turn/start", params).await?);
                }
                Some(Command::SetMode(mode, reply)) => {
                    let _ = reply.send(change(None, &mode));
                }
                Some(Command::SetOption { option, value, reply }) => {
                    let _ = reply.send(change(Some(&option), &value));
                }
                Some(Command::Stop) | None => {
                    shared.cancel();
                    turn.interrupt(rpc, thread).await?;
                    return Ok(());
                }
            },
            _ = shared.interrupt.notified() => {
                if shared.cancelling() {
                    turn.interrupt(rpc, thread).await?;
                }
            },
            Some(answer) = replies.recv() => rpc.send(answer).await?,
            msg = rpc.read() => turn.receive(rpc, thread, shared, &answers, msg?, cwd).await?,
        }
    }
}
