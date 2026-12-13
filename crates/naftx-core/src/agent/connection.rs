//! Speaking ACP (protocol v1) to an agent process.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::SyncSender;
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AgentCapabilities, CloseSessionRequest, ContentBlock, DeleteSessionRequest, ErrorCode,
    Implementation, InitializeRequest, InitializeResponse, LoadSessionRequest, NewSessionRequest,
    PromptRequest, PromptResponse, RequestPermissionRequest, ResumeSessionRequest, SessionConfigId,
    SessionConfigOption, SessionId, SessionModeState, SessionNotification,
    SetSessionConfigOptionRequest, SetSessionModeRequest, StopReason, TextContent,
};
use agent_client_protocol::{Agent, ByteStreams, Client, Error};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

use super::controls::{ControlChange, Controls, MODE_KEY, OPTION_KEY};
use super::turn::Shared;
use super::{AgentBackend, AgentConnection, AgentKind, TurnOutcome};
use crate::CoreError;

/// How long a cancelled turn has to end before the session is closed anyway.
const CANCEL_GRACE: Duration = Duration::from_secs(5);
/// How long the agent has to close the session before its input is closed.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const HISTORY_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) type Reply = SyncSender<crate::Result<()>>;

pub(super) enum Command {
    /// Content blocks of one prompt, in order.
    Prompt(Vec<String>),
    SetMode(String, Reply),
    SetOption {
        option: String,
        value: String,
        reply: Reply,
    },
    Stop,
}

/// What to pick up from earlier sessions of the thread.
#[derive(Debug, Clone, Default)]
pub(super) struct Resume {
    /// The agent's own id of the conversation to continue.
    pub(super) session: Option<String>,
    /// Remembered settings, by key.
    pub(super) settings: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub(super) struct Opened {
    pub(super) agent_session_id: String,
    /// The earlier conversation was continued.
    pub(super) resumed: bool,
}

/// An error worth showing to the user.
fn explain(agent: AgentKind, err: &Error) -> String {
    if err.code == ErrorCode::AuthRequired {
        return agent.sign_in().to_owned();
    }
    let details = err
        .data
        .as_ref()
        .and_then(|data| data.get("details")?.as_str());
    match details {
        Some(details) => format!("{}: {details}", err.message),
        None => err.message.clone(),
    }
}

async fn initialize(connection: &ConnectionTo<Agent>) -> Result<InitializeResponse, Error> {
    let client = Implementation::new("naftx", env!("CARGO_PKG_VERSION"));
    // No file system or terminal capabilities: the agent uses its own tools.
    let request = InitializeRequest::new(ProtocolVersion::V1).client_info(client);
    connection.send_request(request).block_task().await
}

/// Asks the agent to change mode. Uses the mode option when it has one.
pub(super) async fn request_mode(
    connection: &ConnectionTo<Agent>,
    session: &SessionId,
    controls: &Controls,
    mode: &str,
) -> Result<ControlChange, Error> {
    if let Some(option) = controls.mode_option() {
        return request_option(connection, session, option.clone(), mode).await;
    }
    connection
        .send_request(SetSessionModeRequest::new(session.clone(), mode.to_owned()))
        .block_task()
        .await?;
    Ok(ControlChange::Mode(mode.to_owned()))
}

pub(super) async fn request_option(
    connection: &ConnectionTo<Agent>,
    session: &SessionId,
    option: SessionConfigId,
    value: &str,
) -> Result<ControlChange, Error> {
    let request = SetSessionConfigOptionRequest::new(session.clone(), option, value);
    let updated = connection.send_request(request).block_task().await?;
    Ok(ControlChange::Options(updated.config_options))
}

/// Switches the session to asking before it acts, whatever the user's own
/// default is. Fails rather than continuing in a more permissive mode.
async fn require_supervised(
    connection: &ConnectionTo<Agent>,
    agent: AgentKind,
    session: &SessionId,
    controls: &mut Controls,
) -> Result<(), String> {
    let refused = || {
        format!(
            "{} could not be set to ask before acting, so it was not started.",
            agent.name()
        )
    };
    let Some(ask) = controls.supervised().map(str::to_owned) else {
        return Err(refused());
    };
    let change = request_mode(connection, session, controls, &ask)
        .await
        .map_err(|err| format!("{} {}", refused(), explain(agent, &err)))?;
    controls.apply(change);
    if controls.settings.mode.as_deref() == Some(ask.as_str()) {
        Ok(())
    } else {
        Err(refused())
    }
}

/// Puts the thread's mode and options in place, where the agent offers them.
/// A choice the agent refuses is left out: the session stays supervised.
async fn restore(
    connection: &ConnectionTo<Agent>,
    agent: AgentKind,
    session: &SessionId,
    controls: &mut Controls,
    settings: &[(String, String)],
) {
    for (key, value) in settings {
        let request = if key == MODE_KEY {
            if !controls.has_mode(value) || controls.settings.mode.as_ref() == Some(value) {
                continue;
            }
            request_mode(connection, session, controls, value).await
        } else if let Some(option) = key.strip_prefix(OPTION_KEY) {
            let current = controls.settings.options.iter().find(|o| o.id == option);
            if !controls.offers(option, value) || current.is_some_and(|o| &o.value == value) {
                continue;
            }
            request_option(connection, session, SessionConfigId::new(option), value).await
        } else {
            continue;
        };
        match request {
            Ok(change) => controls.apply(change),
            Err(err) => eprintln!(
                "naftxd: {} kept its setting {key}: {}",
                agent.name(),
                explain(agent, &err)
            ),
        }
    }
}

/// Makes sure the session ended up in the thread's mode, or else in the one
/// that asks: restoring an option must not have moved it elsewhere.
async fn check_mode(
    connection: &ConnectionTo<Agent>,
    agent: AgentKind,
    session: &SessionId,
    controls: &mut Controls,
    settings: &[(String, String)],
) -> Result<(), String> {
    let wanted = settings
        .iter()
        .find(|(key, value)| key == MODE_KEY && controls.has_mode(value))
        .map(|(_, value)| value.clone())
        .or_else(|| controls.supervised().map(str::to_owned));
    if controls.settings.mode == wanted {
        return Ok(());
    }
    if let Some(wanted) = &wanted
        && let Ok(change) = request_mode(connection, session, controls, wanted).await
    {
        controls.apply(change);
    }
    if controls.settings.mode == wanted {
        return Ok(());
    }
    require_supervised(connection, agent, session, controls).await
}

struct OpenSession {
    id: SessionId,
    controls: Controls,
    resumed: bool,
    can_close: bool,
}

/// Continues the earlier conversation if the agent can, by `session/resume`
/// or else `session/load`. `None` when it cannot or would not.
///
/// A loaded session replays its history as updates. They arrive before the
/// session is connected to the turn state, so they are ignored: the thread
/// already has that history.
async fn continue_session(
    connection: &ConnectionTo<Agent>,
    agent: AgentKind,
    capabilities: &AgentCapabilities,
    cwd: &Path,
    id: &str,
) -> Result<Option<(Option<SessionModeState>, Option<Vec<SessionConfigOption>>)>, String> {
    let result = if capabilities.session_capabilities.resume.is_some() {
        let request = ResumeSessionRequest::new(SessionId::new(id), cwd);
        connection
            .send_request(request)
            .block_task()
            .await
            .map(|response| (response.modes, response.config_options))
    } else if capabilities.load_session {
        let request = LoadSessionRequest::new(SessionId::new(id), cwd);
        connection
            .send_request(request)
            .block_task()
            .await
            .map(|response| (response.modes, response.config_options))
    } else {
        return Ok(None);
    };
    match result {
        Ok(found) => Ok(Some(found)),
        Err(err) if err.code == ErrorCode::AuthRequired => Err(explain(agent, &err)),
        Err(err) => {
            eprintln!(
                "naftxd: {} could not continue session {id}: {}",
                agent.name(),
                explain(agent, &err)
            );
            Ok(None)
        }
    }
}

async fn open_session(
    connection: &ConnectionTo<Agent>,
    agent: AgentKind,
    cwd: &Path,
    resume: &Resume,
) -> Result<OpenSession, String> {
    let explained = |err: Error| explain(agent, &err);
    let capabilities = initialize(connection)
        .await
        .map_err(explained)?
        .agent_capabilities;
    let continued = match &resume.session {
        Some(id) => continue_session(connection, agent, &capabilities, cwd, id)
            .await?
            .map(|found| (SessionId::new(id.as_str()), found)),
        None => None,
    };
    let resumed = continued.is_some();
    let (id, (modes, options)) = match continued {
        Some(continued) => continued,
        None => {
            let session = connection
                .send_request(NewSessionRequest::new(cwd))
                .block_task()
                .await
                .map_err(explained)?;
            (session.session_id, (session.modes, session.config_options))
        }
    };
    let mut controls = Controls::new(modes.as_ref(), options.as_deref());
    require_supervised(connection, agent, &id, &mut controls).await?;
    restore(connection, agent, &id, &mut controls, &resume.settings).await;
    check_mode(connection, agent, &id, &mut controls, &resume.settings).await?;
    Ok(OpenSession {
        id,
        controls,
        resumed,
        can_close: capabilities.session_capabilities.close.is_some(),
    })
}

fn finish_prompt(agent: AgentKind, shared: &Shared, result: Result<PromptResponse, Error>) {
    match result {
        Ok(response) => {
            let outcome = match response.stop_reason {
                StopReason::Cancelled => TurnOutcome::Cancelled,
                StopReason::MaxTokens | StopReason::MaxTurnRequests => TurnOutcome::LimitReached,
                StopReason::Refusal => TurnOutcome::Refused,
                _ => TurnOutcome::Completed,
            };
            shared.finish(outcome, None);
        }
        Err(err) => shared.finish(TurnOutcome::Failed, Some(explain(agent, &err))),
    }
}

/// Validates and sends a change of mode or option, then records what the
/// agent confirmed.
async fn change_setting(
    connection: &ConnectionTo<Agent>,
    agent: AgentKind,
    session: &SessionId,
    shared: &Shared,
    mode: Option<&str>,
    option: Option<(&str, &str)>,
) -> crate::Result<()> {
    let controls = shared.controls();
    let request = match (mode, option) {
        (Some(mode), _) => {
            if !controls.has_mode(mode) {
                return Err(CoreError::Invalid(format!(
                    "{} has no mode `{mode}`",
                    agent.name()
                )));
            }
            request_mode(connection, session, &controls, mode).await
        }
        (None, Some((option, value))) => {
            if !controls.offers(option, value) {
                return Err(CoreError::Invalid(format!(
                    "{} does not offer `{value}` for `{option}`",
                    agent.name()
                )));
            }
            request_option(connection, session, SessionConfigId::new(option), value).await
        }
        (None, None) => return Ok(()),
    };
    let change = request.map_err(|err| CoreError::Agent(explain(agent, &err)))?;
    // An agent may answer that it is in another mode than the one asked for.
    let ignored = mode.is_some_and(|mode| {
        let mut confirmed = controls.clone();
        confirmed.apply(change.clone());
        confirmed.settings.mode.as_deref() != Some(mode)
    });
    shared.apply_controls(change);
    if ignored {
        return Err(CoreError::Agent(format!(
            "{} did not change its mode",
            agent.name()
        )));
    }
    Ok(())
}

/// Opens a session and serves it until told to stop or the agent goes away.
///
/// `opened` is called exactly once unless a stop arrives first, with the
/// session that was opened or the reason it could not be. Returning `false`
/// from it closes the session.
pub(super) async fn serve(
    backend: &dyn AgentBackend,
    agent: AgentKind,
    cwd: &Path,
    resume: Resume,
    shared: Arc<Shared>,
    mut commands: UnboundedReceiver<Command>,
    opened: impl FnOnce(crate::Result<Opened>) -> bool,
) {
    let AgentConnection {
        input,
        output,
        process,
    } = match backend.connect(agent, cwd) {
        Ok(connection) => connection,
        Err(err) => {
            opened(Err(err));
            return;
        }
    };
    if agent == AgentKind::Codex {
        super::codex::serve(input, output, cwd, resume, shared, commands, opened).await;
        process.shutdown().await;
        return;
    }
    let mut opened = Some(opened);
    let updates = shared.clone();
    let approvals = shared.clone();
    let result = Client
        .v1()
        .on_receive_notification(
            async move |notification: SessionNotification, _| {
                updates.on_update(notification);
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _| {
                approvals.on_permission(request, responder);
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(
            ByteStreams::new(input.compat_write(), output.compat()),
            async |connection: ConnectionTo<Agent>| {
                let session = tokio::select! {
                    session = open_session(&connection, agent, cwd, &resume) => session,
                    _ = commands.recv() => return Ok(()),
                    () = connection.incoming_closed() => {
                        Err(format!("{} stopped while starting.", agent.name()))
                    }
                };
                let Some(report) = opened.take() else {
                    return Ok(());
                };
                let OpenSession {
                    id: session,
                    controls,
                    resumed,
                    can_close,
                } = match session {
                    Ok(session) => session,
                    Err(reason) => {
                        report(Err(CoreError::Agent(reason)));
                        return Ok(());
                    }
                };
                shared.connected(connection.clone(), session.clone(), controls);
                let opened = Opened {
                    agent_session_id: session.to_string(),
                    resumed,
                };
                if !report(Ok(opened)) {
                    return Ok(());
                }

                loop {
                    tokio::select! {
                        command = commands.recv() => match command {
                            Some(Command::Prompt(blocks)) => {
                                let turn = shared.clone();
                                let content = blocks
                                    .into_iter()
                                    .map(|text| ContentBlock::Text(TextContent::new(text)))
                                    .collect();
                                connection
                                    .send_request(PromptRequest::new(session.clone(), content))
                                    .on_receiving_result(async move |result| {
                                        finish_prompt(agent, &turn, result);
                                        Ok(())
                                    })?;
                            }
                            Some(Command::SetMode(mode, reply)) => {
                                let result = change_setting(
                                    &connection, agent, &session, &shared, Some(&mode), None,
                                )
                                .await;
                                let _ = reply.send(result);
                            }
                            Some(Command::SetOption { option, value, reply }) => {
                                let result = change_setting(
                                    &connection,
                                    agent,
                                    &session,
                                    &shared,
                                    None,
                                    Some((&option, &value)),
                                )
                                .await;
                                let _ = reply.send(result);
                            }
                            Some(Command::Stop) | None => break,
                        },
                        () = connection.incoming_closed() => break,
                    }
                }

                // Cancelling first lets the agent end the commands it started.
                shared.cancel();
                let wait = async {
                    while shared.busy() {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                };
                tokio::select! {
                    _ = tokio::time::timeout(CANCEL_GRACE, wait) => {}
                    () = connection.incoming_closed() => {}
                }
                // Closing the session lets the agent release what it holds for
                // it, so that it exits as soon as its input closes.
                if can_close {
                    let close = connection
                        .send_request(CloseSessionRequest::new(session.clone()))
                        .block_task();
                    tokio::select! {
                        _ = tokio::time::timeout(CLOSE_TIMEOUT, close) => {}
                        () = connection.incoming_closed() => {}
                    }
                }
                Ok(())
            },
        )
        .await;
    // The connection, and with it the agent's input, is closed by now.

    if let Some(report) = opened.take()
        && let Err(err) = &result
    {
        report(Err(CoreError::Agent(explain(agent, err))));
    }
    let errors = process.shutdown().await;
    if let Err(err) = result {
        eprintln!("naftxd: {} session ended: {err}\n{errors}", agent.as_str());
    }
}

/// Asks the agent to erase its own record of the given sessions.
pub(super) async fn delete_history(
    backend: &dyn AgentBackend,
    agent: AgentKind,
    cwd: &Path,
    sessions: &[String],
) -> crate::Result<()> {
    let AgentConnection {
        input,
        output,
        process,
    } = backend.connect(agent, cwd)?;
    if agent == AgentKind::Codex {
        let result = tokio::time::timeout(
            HISTORY_TIMEOUT,
            super::codex::delete(input, output, sessions),
        )
        .await;
        tokio::time::timeout(super::STOP_TIMEOUT, process.shutdown())
            .await
            .map_err(|_| {
                CoreError::Agent(format!("{agent} history process did not stop in time"))
            })?;
        return result.map_err(|_| CoreError::Agent("Codex did not respond".into()))?;
    }
    let deletion = Client.v1().connect_with(
        ByteStreams::new(input.compat_write(), output.compat()),
        async |connection: ConnectionTo<Agent>| {
            let initialized = initialize(&connection).await?;
            if initialized
                .agent_capabilities
                .session_capabilities
                .delete
                .is_none()
            {
                return Err(Error::method_not_found());
            }
            for session in sessions {
                connection
                    .send_request(DeleteSessionRequest::new(session.clone()))
                    .block_task()
                    .await?;
            }
            Ok(())
        },
    );
    let result = tokio::time::timeout(HISTORY_TIMEOUT, deletion).await;
    tokio::time::timeout(super::STOP_TIMEOUT, process.shutdown())
        .await
        .map_err(|_| CoreError::Agent(format!("{agent} history process did not stop in time")))?;
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(CoreError::Agent(explain(agent, &err))),
        Err(_) => Err(CoreError::Agent(format!(
            "{} did not respond",
            agent.name()
        ))),
    }
}
