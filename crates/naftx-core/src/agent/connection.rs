//! Speaking ACP (protocol v1) to an agent process.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    ContentBlock, DeleteSessionRequest, ErrorCode, Implementation, InitializeRequest,
    InitializeResponse, NewSessionRequest, NewSessionResponse, PromptRequest, PromptResponse,
    RequestPermissionRequest, SessionConfigKind, SessionId, SessionNotification,
    SetSessionConfigOptionRequest, SetSessionModeRequest, StopReason, TextContent,
};
use agent_client_protocol::{Agent, ByteStreams, Client, Error};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

use super::turn::Shared;
use super::{AgentBackend, AgentConnection, TurnOutcome};
use crate::CoreError;

/// The permission mode in which the agent asks before acting.
const ASK_MODE: &str = "default";
/// How long a cancelled turn has to end before the session is closed anyway.
const CANCEL_GRACE: Duration = Duration::from_secs(5);
const HISTORY_TIMEOUT: Duration = Duration::from_secs(30);
const SIGN_IN: &str = "Claude is not signed in. Run `claude auth login` in a terminal, \
                       then start Claude again.";

pub(super) enum Command {
    Prompt(String),
    Stop,
}

/// An error worth showing to the user.
fn explain(err: &Error) -> String {
    if err.code == ErrorCode::AuthRequired {
        return SIGN_IN.to_owned();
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

/// Switches the session to asking before it acts, whatever the user's own
/// default is. Fails rather than continuing in a more permissive mode.
async fn require_ask_mode(
    connection: &ConnectionTo<Agent>,
    session: &NewSessionResponse,
) -> Result<(), String> {
    let refused = || "Claude could not be set to ask before acting, so it was not started.";
    let id = session.session_id.clone();
    let option = session
        .config_options
        .iter()
        .flatten()
        .find(|option| option.id.to_string() == "mode");
    if let Some(option) = option {
        let request = SetSessionConfigOptionRequest::new(id, option.id.clone(), ASK_MODE);
        let updated = connection
            .send_request(request)
            .block_task()
            .await
            .map_err(|err| format!("{} {}", refused(), explain(&err)))?;
        let applied = updated.config_options.iter().any(|option| {
            option.id.to_string() == "mode"
                && matches!(&option.kind, SessionConfigKind::Select(select)
                    if select.current_value.to_string() == ASK_MODE)
        });
        return applied.then_some(()).ok_or_else(|| refused().to_owned());
    }
    let offered = session.modes.as_ref().is_some_and(|modes| {
        modes
            .available_modes
            .iter()
            .any(|mode| mode.id.to_string() == ASK_MODE)
    });
    if !offered {
        return Err(refused().to_owned());
    }
    connection
        .send_request(SetSessionModeRequest::new(id, ASK_MODE))
        .block_task()
        .await
        .map_err(|err| format!("{} {}", refused(), explain(&err)))?;
    Ok(())
}

async fn open_session(connection: &ConnectionTo<Agent>, cwd: &Path) -> Result<SessionId, String> {
    initialize(connection).await.map_err(|err| explain(&err))?;
    let session = connection
        .send_request(NewSessionRequest::new(cwd))
        .block_task()
        .await
        .map_err(|err| explain(&err))?;
    require_ask_mode(connection, &session).await?;
    Ok(session.session_id)
}

fn finish_prompt(shared: &Shared, result: Result<PromptResponse, Error>) {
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
        Err(err) => shared.finish(TurnOutcome::Failed, Some(explain(&err))),
    }
}

/// Opens a session and serves it until told to stop or the agent goes away.
///
/// `opened` is called exactly once unless a stop arrives first, with the
/// agent's session id or the reason it could not be started. Returning `false`
/// from it closes the session.
pub(super) async fn serve(
    backend: &dyn AgentBackend,
    cwd: &Path,
    shared: Arc<Shared>,
    mut commands: UnboundedReceiver<Command>,
    opened: impl FnOnce(crate::Result<String>) -> bool,
) {
    let AgentConnection {
        input,
        output,
        process,
    } = match backend.connect(cwd) {
        Ok(connection) => connection,
        Err(err) => {
            opened(Err(err));
            return;
        }
    };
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
                    session = open_session(&connection, cwd) => session,
                    _ = commands.recv() => return Ok(()),
                    () = connection.incoming_closed() => {
                        Err("Claude stopped while starting.".to_owned())
                    }
                };
                let Some(report) = opened.take() else {
                    return Ok(());
                };
                let session = match session {
                    Ok(session) => session,
                    Err(reason) => {
                        report(Err(CoreError::Agent(reason)));
                        return Ok(());
                    }
                };
                shared.connected(connection.clone(), session.clone());
                if !report(Ok(session.to_string())) {
                    return Ok(());
                }

                loop {
                    tokio::select! {
                        command = commands.recv() => match command {
                            Some(Command::Prompt(text)) => {
                                let turn = shared.clone();
                                let content = vec![ContentBlock::Text(TextContent::new(text))];
                                connection
                                    .send_request(PromptRequest::new(session.clone(), content))
                                    .on_receiving_result(async move |result| {
                                        finish_prompt(&turn, result);
                                        Ok(())
                                    })?;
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
                Ok(())
            },
        )
        .await;

    if let Some(report) = opened.take()
        && let Err(err) = &result
    {
        report(Err(CoreError::Agent(explain(err))));
    }
    let errors = process.shutdown().await;
    if let Err(err) = result {
        eprintln!("naftxd: claude session ended: {err}\n{errors}");
    }
}

/// Asks the agent to erase its own record of the given sessions.
pub(super) async fn delete_history(
    backend: &dyn AgentBackend,
    cwd: &Path,
    sessions: &[String],
) -> crate::Result<()> {
    let AgentConnection {
        input,
        output,
        process,
    } = backend.connect(cwd)?;
    let deletion = Client.v1().connect_with(
        ByteStreams::new(input.compat_write(), output.compat()),
        async |connection: ConnectionTo<Agent>| {
            let agent = initialize(&connection).await?;
            if agent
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
    process.shutdown().await;
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(CoreError::Agent(explain(&err))),
        Err(_) => Err(CoreError::Agent("Claude did not respond".to_owned())),
    }
}
