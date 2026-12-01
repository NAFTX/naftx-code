//! `/api/events`: authenticated event push plus low-latency terminal input.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use naftx_core::daemon::EngineEvent;
use naftx_core::pty::TerminalSize;
use tokio::sync::broadcast::error::RecvError;

use super::auth::{self, Principal};
use super::error::{Failure, blocking};
use super::lifetime::Present;
use super::{AppState, convert};
use crate::{ClientMessage, PROTOCOL_VERSION, ServerEvent};

const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CLIENT_MESSAGE: usize = 64 * 1024;

pub(super) async fn upgrade(
    State(state): State<Arc<AppState>>,
    socket: WebSocketUpgrade,
) -> Response {
    socket
        .max_message_size(MAX_CLIENT_MESSAGE)
        .on_upgrade(move |socket| serve(state, socket))
}

async fn send(socket: &mut WebSocket, event: &ServerEvent) -> bool {
    let Ok(text) = serde_json::to_string(event) else {
        return false;
    };
    socket.send(Message::Text(text.into())).await.is_ok()
}

/// The first text message must carry a valid token.
async fn handshake(state: &Arc<AppState>, socket: &mut WebSocket) -> Option<Principal> {
    let first = tokio::time::timeout(AUTH_TIMEOUT, socket.recv()).await;
    let Ok(Some(Ok(Message::Text(text)))) = first else {
        return None;
    };
    match serde_json::from_str(text.as_str()) {
        Ok(ClientMessage::Authenticate { token }) => auth::authenticate(state, &token).await.ok(),
        _ => None,
    }
}

/// False once the device behind this connection has been revoked.
async fn still_paired(state: &Arc<AppState>, principal: &Principal) -> bool {
    let Principal::Device(id) = principal else {
        return true;
    };
    let id = id.clone();
    blocking(state, move |engine| engine.devices())
        .await
        .is_ok_and(|devices| devices.iter().any(|device| device.id == id))
}

async fn handle(state: &Arc<AppState>, message: ClientMessage) -> Option<ServerEvent> {
    let result = match message {
        ClientMessage::Ping => return Some(ServerEvent::Pong),
        ClientMessage::Authenticate { .. } => Ok(()),
        ClientMessage::SessionInput { session_id, data } => {
            blocking(state, move |engine| {
                engine.sessions().write(&session_id, data.as_bytes())
            })
            .await
        }
        ClientMessage::ResizeSession {
            session_id,
            rows,
            cols,
        } => {
            blocking(state, move |engine| {
                let size = TerminalSize::clamped(rows, cols);
                engine.sessions().resize(&session_id, size)
            })
            .await
        }
    };
    result.err().map(|failure| ServerEvent::Error {
        error: failure.body,
    })
}

async fn serve(state: Arc<AppState>, mut socket: WebSocket) {
    // Subscribe before authenticating so that no revocation or change can fall
    // between the check and the first delivered event.
    let mut events = state.engine.subscribe();
    let mut shutdown = state.shutdown.subscribe();
    let Some(principal) = handshake(&state, &mut socket).await else {
        let error = Failure::unauthorized().body;
        send(&mut socket, &ServerEvent::Error { error }).await;
        return;
    };
    // Counted before `Ready`, so a client that has seen it is known to be here.
    let _present = (principal == Principal::Local).then(|| Present::new(state.clone()));
    let ready = ServerEvent::Ready {
        protocol_version: PROTOCOL_VERSION,
    };
    if !send(&mut socket, &ready).await {
        return;
    }

    // Discards the lock guard `wait_for` returns, which is not `Send`.
    let stopped = async move {
        let _ = shutdown.wait_for(|stop| *stop).await;
    };
    tokio::pin!(stopped);

    loop {
        let outgoing = tokio::select! {
            () = &mut stopped => break,
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    if !still_paired(&state, &principal).await {
                        break;
                    }
                    match serde_json::from_str(text.as_str()) {
                        Ok(message) => handle(&state, message).await,
                        Err(err) => Some(ServerEvent::Error {
                            error: crate::ApiError {
                                code: "invalid".into(),
                                message: err.to_string(),
                            },
                        }),
                    }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => None,
            },
            event = events.recv() => match event {
                Ok(EngineEvent::DeviceRevoked { device_id })
                    if principal == Principal::Device(device_id.clone()) => break,
                Ok(event) => convert::event(event),
                Err(RecvError::Lagged(skipped)) => {
                    // The dropped events may have included a revocation.
                    if !still_paired(&state, &principal).await {
                        break;
                    }
                    Some(ServerEvent::Lagged { skipped })
                }
                Err(RecvError::Closed) => break,
            },
        };
        if let Some(event) = outgoing
            && !send(&mut socket, &event).await
        {
            break;
        }
    }
}
