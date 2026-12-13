//! API failures and the bridge to the blocking engine.

use std::sync::Arc;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use naftx_core::CoreError;
use naftx_core::daemon::Engine;
use naftx_core::trust::TrustError;

use super::{AppState, trust};
use crate::{ApiError, CODE_PROJECT_UNTRUSTED};

#[derive(Debug)]
pub(crate) struct Failure {
    status: StatusCode,
    pub(crate) body: ApiError,
}

impl Failure {
    pub(crate) fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            body: ApiError::new(code, message),
        }
    }

    pub(crate) fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "a valid token is required",
        )
    }

    pub(crate) fn forbidden() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "only a client on the daemon's machine may do this",
        )
    }

    pub(crate) fn internal(detail: impl std::fmt::Display) -> Self {
        // Details stay in the daemon's own output; remote clients get none.
        eprintln!("naftxd: internal error: {detail}");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "internal error",
        )
    }
}

impl From<CoreError> for Failure {
    fn from(err: CoreError) -> Self {
        match err {
            CoreError::ProjectUntrusted {
                project_path,
                inspection,
            } => {
                let message =
                    format!("project must be trusted before starting an agent: {project_path}");
                Self {
                    status: StatusCode::FORBIDDEN,
                    body: ApiError {
                        code: CODE_PROJECT_UNTRUSTED.to_owned(),
                        message,
                        project_path: Some(project_path),
                        inspection: Some(Box::new(trust::inspection(*inspection))),
                    },
                }
            }
            CoreError::Trust(
                err @ (TrustError::InvalidPath { .. } | TrustError::NotDirectory(_)),
            ) => Self::new(StatusCode::BAD_REQUEST, "invalid", err.to_string()),
            other => {
                let (status, code) = match &other {
                    CoreError::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
                    CoreError::Invalid(_) => (StatusCode::BAD_REQUEST, "invalid"),
                    CoreError::DirtyWorktree(_) => (StatusCode::CONFLICT, "dirty_worktree"),
                    CoreError::Git(_) => (StatusCode::UNPROCESSABLE_ENTITY, "git"),
                    CoreError::Pty(_) => (StatusCode::UNPROCESSABLE_ENTITY, "terminal"),
                    CoreError::Agent(_) => (StatusCode::UNPROCESSABLE_ENTITY, "agent"),
                    CoreError::Busy => (StatusCode::CONFLICT, "busy"),
                    CoreError::Branch(git) => match super::git::failure(git) {
                        Some(mapped) => mapped,
                        None => return Self::internal(other),
                    },
                    _ => return Self::internal(other),
                };
                Self::new(status, code, other.to_string())
            }
        }
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

/// Runs a blocking engine call off the async workers.
pub(crate) async fn blocking<T: Send + 'static>(
    state: &Arc<AppState>,
    call: impl FnOnce(&Engine) -> Result<T, CoreError> + Send + 'static,
) -> Result<T, Failure> {
    let engine = state.engine.clone();
    tokio::task::spawn_blocking(move || call(&engine))
        .await
        .map_err(Failure::internal)?
        .map_err(Failure::from)
}
