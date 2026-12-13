//! HTTP routes for permission modes.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::routing::{get, put};
use naftx_core::agent as core;
use naftx_core::daemon::ProjectMode;
use serde::Deserialize;

use super::AppState;
use super::auth::{LocalOnly, Principal};
use super::convert;
use super::error::{Failure, blocking};
use crate::{
    PermissionMode, ProjectPermissionMode, Settings, Thread, UpdateDefaultPermissionMode,
    UpdateProjectPermissionMode, UpdateThreadMode,
};

type Reply<T> = Result<Json<T>, Failure>;
type App = State<Arc<AppState>>;

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/settings/permission-mode", put(set_default))
        .route("/projects/mode", get(project).put(set_project))
        .route("/threads/{thread}/mode", put(set_thread))
}

pub(super) fn mode(mode: core::PermissionMode) -> PermissionMode {
    match mode {
        core::PermissionMode::Supervised => PermissionMode::Supervised,
        core::PermissionMode::AutoAcceptEdits => PermissionMode::AutoAcceptEdits,
        core::PermissionMode::FullAccess => PermissionMode::FullAccess,
    }
}

fn core_mode(mode: PermissionMode) -> core::PermissionMode {
    match mode {
        PermissionMode::Supervised => core::PermissionMode::Supervised,
        PermissionMode::AutoAcceptEdits => core::PermissionMode::AutoAcceptEdits,
        PermissionMode::FullAccess => core::PermissionMode::FullAccess,
    }
}

fn project_mode(found: ProjectMode) -> ProjectPermissionMode {
    ProjectPermissionMode {
        project_path: found.project_path,
        permission_mode: found.permission_mode.map(mode),
        effective: mode(found.effective),
    }
}

/// Paired devices may change a thread's mode, as they may approve its actions.
async fn set_thread(
    _: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
    Json(update): Json<UpdateThreadMode>,
) -> Reply<Thread> {
    let record = blocking(&state, move |engine| {
        let chosen = update.permission_mode.map(core_mode);
        engine.set_thread_mode(&thread_id, chosen, update.plan)
    })
    .await?;
    Ok(Json(convert::thread(record)))
}

async fn set_default(
    _: LocalOnly,
    State(state): App,
    Json(update): Json<UpdateDefaultPermissionMode>,
) -> Reply<Settings> {
    let config = blocking(&state, move |engine| {
        engine.set_default_permission_mode(core_mode(update.permission_mode))
    })
    .await?;
    Ok(Json(convert::settings(config)))
}

#[derive(Debug, Deserialize)]
struct ProjectQuery {
    path: String,
}

async fn project(
    _: Principal,
    State(state): App,
    Query(query): Query<ProjectQuery>,
) -> Reply<ProjectPermissionMode> {
    let found = blocking(&state, move |engine| {
        engine.project_permission_mode(&PathBuf::from(query.path))
    })
    .await?;
    Ok(Json(project_mode(found)))
}

async fn set_project(
    _: LocalOnly,
    State(state): App,
    Json(update): Json<UpdateProjectPermissionMode>,
) -> Reply<ProjectPermissionMode> {
    let found = blocking(&state, move |engine| {
        engine.set_project_permission_mode(
            &PathBuf::from(update.path),
            update.permission_mode.map(core_mode),
        )
    })
    .await?;
    Ok(Json(project_mode(found)))
}
