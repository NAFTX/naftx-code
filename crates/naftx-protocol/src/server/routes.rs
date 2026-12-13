//! The REST API.
//!
//! Every handler except health, pairing exchange and the PWA takes a
//! [`Principal`] or [`LocalOnly`] extractor. The WebSocket authenticates in its
//! first message.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::map_response;
use axum::response::Response;
use axum::routing::{any, delete, get, post, put};
use axum::{Json, Router};
use naftx_core::agent;
use naftx_core::db::Role;
use naftx_core::pty::{AgentCommand, TerminalSize};

use super::auth::{self, LocalOnly, Principal};
use super::error::{Failure, blocking};
use super::{AppState, convert, lifetime, pwa, trust, ws};
use crate::{
    AgentKind, AgentPrompt, AgentSettings, AgentState, CreateThread, Device, Health, Message,
    PROTOCOL_VERSION, PairRequest, PairResponse, PairingCode, PermissionAnswer, PostMessage,
    RenameThread, SERVICE_NAME, Session, SessionInput, SessionSize, SetMode, SetOption, Settings,
    StartSession, Thread, ThreadDeletion, UpdateTelemetry,
};

type Reply<T> = Result<Json<T>, Failure>;
type Empty = Result<StatusCode, Failure>;
type App = State<Arc<AppState>>;

pub(super) fn router(state: Arc<AppState>) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .route("/settings", get(settings))
        .route("/settings/telemetry", put(set_telemetry))
        .route("/pair/start", post(start_pairing))
        .route("/pair/exchange", post(exchange_code))
        .route("/devices", get(devices))
        .route("/devices/{device}", delete(revoke_device))
        .route(
            "/projects/trust",
            get(trust::list).put(trust::grant).delete(trust::revoke),
        )
        .route("/projects/trust/inspect", get(trust::inspect))
        .route("/threads", get(threads).post(create_thread))
        .route(
            "/threads/{thread}",
            delete(delete_thread).patch(rename_thread),
        )
        .route(
            "/threads/{thread}/messages",
            get(messages).post(post_message),
        )
        .route(
            "/threads/{thread}/messages/{message}",
            delete(delete_message),
        )
        .route("/threads/{thread}/sessions", post(start_session))
        .route("/sessions", get(sessions))
        .route("/sessions/{session}", delete(kill_session))
        .route("/sessions/{session}/input", post(session_input))
        .route("/sessions/{session}/resize", post(resize_session))
        .route("/sessions/{session}/agent", get(agent_state))
        .route("/sessions/{session}/prompt", post(prompt))
        .route(
            "/sessions/{session}/permissions/{request}",
            post(answer_permission),
        )
        .route("/sessions/{session}/cancel", post(cancel_turn))
        // Modes and options (such as the model) of an agent session.
        .route("/sessions/{session}/mode", put(set_mode))
        .route("/sessions/{session}/options", put(set_option))
        .merge(super::git::routes())
        .merge(super::modes::routes())
        .route("/shutdown", post(shutdown))
        .route("/leave", post(leave))
        .route("/events", any(ws::upgrade))
        .fallback(unknown_endpoint)
        .layer(map_response(no_store));

    Router::new()
        .nest("/api", api)
        .fallback(pwa::serve)
        .with_state(state)
}

async fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn unknown_endpoint() -> Failure {
    Failure::new(StatusCode::NOT_FOUND, "not_found", "no such endpoint")
}

async fn health() -> Json<Health> {
    Json(Health {
        service: SERVICE_NAME.to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol_version: PROTOCOL_VERSION,
    })
}

async fn settings(_: Principal, State(state): App) -> Json<Settings> {
    Json(convert::settings(state.engine.config()))
}

async fn set_telemetry(
    _: LocalOnly,
    State(state): App,
    Json(update): Json<UpdateTelemetry>,
) -> Reply<Settings> {
    let config = blocking(&state, move |engine| engine.set_telemetry(update.enabled)).await?;
    Ok(Json(convert::settings(config)))
}

async fn start_pairing(_: LocalOnly, State(state): App) -> Reply<PairingCode> {
    state.auth.issue_code().map(Json).map_err(Failure::internal)
}

async fn exchange_code(State(state): App, Json(request): Json<PairRequest>) -> Reply<PairResponse> {
    if request.device_name.trim().is_empty() || request.device_name.len() > 128 {
        // Checked first so that a bad name does not use up the code.
        return Err(Failure::new(
            StatusCode::BAD_REQUEST,
            "invalid",
            "device name must be 1-128 bytes",
        ));
    }
    if !state.auth.redeem_code(&request.code) {
        return Err(Failure::new(
            StatusCode::UNAUTHORIZED,
            "invalid_code",
            "the pairing code is wrong, used or expired",
        ));
    }
    let token = auth::random_token().map_err(Failure::internal)?;
    let hash = auth::hash_token(&token);
    let device = blocking(&state, move |engine| {
        engine.add_device(&request.device_name, &hash)
    })
    .await?;
    Ok(Json(PairResponse {
        device_id: device.id,
        token,
    }))
}

async fn devices(_: LocalOnly, State(state): App) -> Reply<Vec<Device>> {
    let records = blocking(&state, |engine| engine.devices()).await?;
    Ok(Json(records.into_iter().map(convert::device).collect()))
}

async fn revoke_device(_: LocalOnly, State(state): App, Path(id): Path<String>) -> Empty {
    blocking(&state, move |engine| engine.revoke_device(&id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn threads(_: Principal, State(state): App) -> Reply<Vec<Thread>> {
    let records = blocking(&state, |engine| engine.threads()).await?;
    Ok(Json(records.into_iter().map(convert::thread).collect()))
}

async fn create_thread(
    _: Principal,
    State(state): App,
    Json(request): Json<CreateThread>,
) -> Reply<Thread> {
    let record = blocking(&state, move |engine| {
        engine.create_thread(&request.title, &PathBuf::from(request.project_path))
    })
    .await?;
    Ok(Json(convert::thread(record)))
}

async fn delete_thread(
    _: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
) -> Reply<ThreadDeletion> {
    let id = thread_id.clone();
    let deletion = blocking(&state, move |engine| engine.delete_thread(&id)).await?;
    Ok(Json(ThreadDeletion {
        thread_id,
        worktree_retained: deletion
            .worktree_retained
            .map(|path| path.display().to_string()),
        agent_history_retained: deletion.agent_history_retained,
    }))
}

async fn rename_thread(
    _: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
    Json(request): Json<RenameThread>,
) -> Reply<Thread> {
    let record = blocking(&state, move |engine| {
        engine.rename_thread(&thread_id, &request.title)
    })
    .await?;
    Ok(Json(convert::thread(record)))
}

async fn messages(
    _: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
) -> Reply<Vec<Message>> {
    let records = blocking(&state, move |engine| engine.messages(&thread_id)).await?;
    Ok(Json(records.into_iter().map(convert::message).collect()))
}

async fn post_message(
    _: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
    Json(request): Json<PostMessage>,
) -> Reply<Message> {
    let record = blocking(&state, move |engine| {
        engine.add_message(&thread_id, Role::User, &request.body)
    })
    .await?;
    Ok(Json(convert::message(record)))
}

async fn delete_message(
    _: Principal,
    State(state): App,
    Path((thread_id, message_id)): Path<(String, String)>,
) -> Empty {
    blocking(&state, move |engine| {
        engine.delete_message(&thread_id, &message_id)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn sessions(_: Principal, State(state): App) -> Json<Vec<Session>> {
    let running = state.engine.list_sessions();
    Json(running.into_iter().map(convert::session).collect())
}

async fn start_session(
    principal: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
    Json(request): Json<StartSession>,
) -> Reply<Session> {
    let agent = match request.agent {
        AgentKind::Claude => agent::AgentKind::Claude,
        AgentKind::Codex => agent::AgentKind::Codex,
        AgentKind::Custom { program, args } => {
            if principal != Principal::Local {
                return Err(Failure::forbidden());
            }
            let command = AgentCommand::new(program, args);
            let size = TerminalSize::clamped(request.rows, request.cols);
            let info = blocking(&state, move |engine| {
                engine.start_session(&thread_id, &command, size)
            })
            .await?;
            return Ok(Json(convert::session(info)));
        }
    };
    let info = blocking(&state, move |engine| engine.start_agent(&thread_id, agent)).await?;
    Ok(Json(convert::session(info)))
}

async fn session_input(
    _: Principal,
    State(state): App,
    Path(session_id): Path<String>,
    Json(input): Json<SessionInput>,
) -> Empty {
    blocking(&state, move |engine| {
        engine.sessions().write(&session_id, input.data.as_bytes())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn resize_session(
    _: Principal,
    State(state): App,
    Path(session_id): Path<String>,
    Json(size): Json<SessionSize>,
) -> Empty {
    let size = TerminalSize::clamped(size.rows, size.cols);
    blocking(&state, move |engine| {
        engine.sessions().resize(&session_id, size)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn kill_session(_: Principal, State(state): App, Path(session_id): Path<String>) -> Empty {
    blocking(&state, move |engine| engine.stop_session(&session_id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn agent_state(
    _: Principal,
    State(state): App,
    Path(session_id): Path<String>,
) -> Reply<AgentState> {
    let current = blocking(&state, move |engine| engine.agent_state(&session_id)).await?;
    Ok(Json(convert::agent_state(current)))
}

async fn prompt(
    _: Principal,
    State(state): App,
    Path(session_id): Path<String>,
    Json(request): Json<AgentPrompt>,
) -> Reply<Message> {
    let record = blocking(&state, move |engine| {
        engine.prompt_agent(&session_id, &request.text)
    })
    .await?;
    Ok(Json(convert::message(record)))
}

async fn answer_permission(
    _: Principal,
    State(state): App,
    Path((session_id, request_id)): Path<(String, String)>,
    Json(answer): Json<PermissionAnswer>,
) -> Empty {
    blocking(&state, move |engine| {
        engine.respond_permission(&session_id, &request_id, &answer.choice_id)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn cancel_turn(_: Principal, State(state): App, Path(session_id): Path<String>) -> Empty {
    blocking(&state, move |engine| engine.cancel_turn(&session_id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_mode(
    _: Principal,
    State(state): App,
    Path(session_id): Path<String>,
    Json(request): Json<SetMode>,
) -> Reply<AgentSettings> {
    let settings = blocking(&state, move |engine| {
        engine.set_agent_mode(&session_id, &request.mode_id)
    })
    .await?;
    Ok(Json(convert::agent_settings(settings)))
}

async fn set_option(
    _: Principal,
    State(state): App,
    Path(session_id): Path<String>,
    Json(request): Json<SetOption>,
) -> Reply<AgentSettings> {
    let settings = blocking(&state, move |engine| {
        engine.set_agent_option(&session_id, &request.option_id, &request.value)
    })
    .await?;
    Ok(Json(convert::agent_settings(settings)))
}

async fn shutdown(_: LocalOnly, State(state): App) -> StatusCode {
    state.shutdown.send_replace(true);
    StatusCode::NO_CONTENT
}

/// A local app is closing.
async fn leave(_: LocalOnly, State(state): App) -> StatusCode {
    lifetime::leave(&state);
    StatusCode::NO_CONTENT
}
