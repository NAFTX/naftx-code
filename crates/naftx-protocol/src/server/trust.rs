//! HTTP routes and wire conversions for project trust.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use naftx_core::trust as core;
use serde::Deserialize;

use super::AppState;
use super::auth::{LocalOnly, Principal};
use super::error::{Failure, blocking};
use crate::{
    HookEntry, PermissionRule, ProjectInspection, ProjectMcpServer, TrustProjectRequest,
    TrustedProject,
};

type Reply<T> = Result<Json<T>, Failure>;
type Empty = Result<StatusCode, Failure>;
type App = State<Arc<AppState>>;

#[derive(Debug, Deserialize)]
pub(super) struct InspectQuery {
    path: String,
}

pub(super) fn trusted_project(record: core::TrustedProject) -> TrustedProject {
    TrustedProject {
        project_path: record.project_path,
        trusted_at_ms: record.trusted_at_ms,
    }
}

pub(super) fn inspection(report: core::ProjectInspection) -> ProjectInspection {
    ProjectInspection {
        project_path: report.project_path,
        trusted: report.trusted,
        trusted_at_ms: report.trusted_at_ms,
        has_executable_config: report.has_executable_config,
        settings_files: report.settings_files,
        hooks: report
            .hooks
            .into_iter()
            .map(|h| HookEntry {
                source_file: h.source_file,
                event: h.event,
                commands: h.commands,
                runs_on_start: h.runs_on_start,
            })
            .collect(),
        permission_allows: report
            .permission_allows
            .into_iter()
            .map(|p| PermissionRule {
                source_file: p.source_file,
                rule: p.rule,
            })
            .collect(),
        mcp_servers: report
            .mcp_servers
            .into_iter()
            .map(|m| ProjectMcpServer {
                source_file: m.source_file,
                name: m.name,
                command: m.command,
                args: m.args,
                url: m.url,
            })
            .collect(),
        instruction_files: report.instruction_files,
        claude_agents: report.claude_agents,
        claude_commands: report.claude_commands,
        claude_skills: report.claude_skills,
        codex_files: report.codex_files,
        warnings: report.warnings,
    }
}

pub(super) async fn list(_: Principal, State(state): App) -> Reply<Vec<TrustedProject>> {
    let records = blocking(&state, |engine| engine.trusted_projects()).await?;
    Ok(Json(records.into_iter().map(trusted_project).collect()))
}

pub(super) async fn inspect(
    _: Principal,
    State(state): App,
    Query(query): Query<InspectQuery>,
) -> Reply<ProjectInspection> {
    let report = blocking(&state, move |engine| {
        engine.inspect_project(&PathBuf::from(query.path))
    })
    .await?;
    Ok(Json(inspection(report)))
}

pub(super) async fn grant(
    _: LocalOnly,
    State(state): App,
    Json(request): Json<TrustProjectRequest>,
) -> Reply<TrustedProject> {
    let record = blocking(&state, move |engine| {
        engine.trust_project(&PathBuf::from(request.path))
    })
    .await?;
    Ok(Json(trusted_project(record)))
}

pub(super) async fn revoke(
    _: LocalOnly,
    State(state): App,
    Json(request): Json<TrustProjectRequest>,
) -> Empty {
    blocking(&state, move |engine| {
        engine.revoke_project_trust(&PathBuf::from(request.path))
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
