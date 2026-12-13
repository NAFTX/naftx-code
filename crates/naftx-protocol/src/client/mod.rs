//! Blocking client for `naftxd`. Call it from a background thread.

mod detach;
mod git;
mod local;
mod stream;
mod trust;
mod url;

use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use ureq::Body;
use ureq::http::Response;

use crate::{
    AgentKind, AgentPrompt, AgentSettings, AgentState, ApiError, CreateThread, Device, Health,
    Message, PairRequest, PairResponse, PairingCode, PermissionAnswer, PermissionMode, PostMessage,
    ProjectPermissionMode, ProjectUntrustedError, RenameThread, Session, SessionInput, SessionSize,
    SetMode, SetOption, Settings, StartSession, Thread, ThreadDeletion,
    UpdateDefaultPermissionMode, UpdateProjectPermissionMode, UpdateTelemetry, UpdateThreadMode,
};

pub use detach::spawn_detached;
pub use local::{connect_local, ensure_daemon};
pub use stream::EventStream;
use url::BaseUrl;

const TIMEOUT: Duration = Duration::from_secs(30);
/// Starting an agent, or erasing its history, waits on another program.
const AGENT_TIMEOUT: Duration = Duration::from_secs(90);
/// A closing app does not wait long for a daemon that is not answering.
const LEAVE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;

pub type Result<T> = std::result::Result<T, ClientError>;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("invalid daemon URL `{0}`")]
    InvalidUrl(String),
    #[error("refusing to use plain HTTP with `{0}`; use https or a loopback tunnel")]
    InsecureUrl(String),
    #[error("invalid identifier")]
    InvalidId,
    #[error("could not reach the daemon: {0}")]
    Transport(String),
    #[error("{message}")]
    Api {
        status: u16,
        code: String,
        message: String,
        /// Populated when `code == "project_untrusted"`.
        untrusted: Option<Box<ProjectUntrustedError>>,
    },
    #[error("unexpected response from the daemon: {0}")]
    Protocol(String),
    #[error("naftxd is unavailable: {0}")]
    Unavailable(String),
}

impl ClientError {
    /// Returns the untrusted-project payload when an API call failed with
    /// `project_untrusted`.
    pub fn project_untrusted(&self) -> Option<&ProjectUntrustedError> {
        match self {
            Self::Api { untrusted, .. } => untrusted.as_deref(),
            _ => None,
        }
    }
}

fn transport(err: impl std::fmt::Display) -> ClientError {
    ClientError::Transport(err.to_string())
}

#[derive(Clone)]
pub struct Client {
    base: BaseUrl,
    token: String,
    agent: ureq::Agent,
}

// Written by hand so that the token can never be logged.
impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("base", &self.base.as_str())
            .finish_non_exhaustive()
    }
}

fn agent(base: &BaseUrl) -> ureq::Agent {
    let mut config = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .http_status_as_error(false)
        .max_redirects(0);
    if base.is_loopback() {
        // An `HTTP_PROXY` variable must never see local traffic or its token.
        config = config.proxy(None);
    }
    config.build().into()
}

/// Rejects identifiers that could change which endpoint a path addresses.
fn segment(id: &str) -> Result<&str> {
    let safe = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    safe.then_some(id).ok_or(ClientError::InvalidId)
}

fn check(mut response: Response<Body>) -> Result<Response<Body>> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let text = response.body_mut().read_to_string().unwrap_or_default();
    let error = serde_json::from_str::<ApiError>(&text)
        .unwrap_or_else(|_| ApiError::new("http", format!("HTTP {status}: {text}")));
    let untrusted = match (error.project_path, error.inspection) {
        (Some(project_path), Some(inspection)) => Some(Box::new(ProjectUntrustedError {
            project_path,
            inspection: *inspection,
        })),
        _ => None,
    };
    Err(ClientError::Api {
        status: status.as_u16(),
        code: error.code,
        message: error.message,
        untrusted,
    })
}

fn json<T: DeserializeOwned>(response: Response<Body>) -> Result<T> {
    check(response)?
        .body_mut()
        .with_config()
        .limit(MAX_RESPONSE_BYTES)
        .read_json()
        .map_err(|err| ClientError::Protocol(err.to_string()))
}

impl Client {
    /// `token` is the daemon's local token or a paired device's session token.
    /// Plain `http` is accepted for loopback hosts only.
    pub fn new(base_url: &str, token: impl Into<String>) -> Result<Self> {
        let base = BaseUrl::parse(base_url)?;
        let agent = agent(&base);
        Ok(Self {
            base,
            token: token.into(),
            agent,
        })
    }

    /// Exchanges a single-use pairing code for a device session.
    pub fn pair(base_url: &str, code: &str, device_name: &str) -> Result<(Self, PairResponse)> {
        let mut client = Self::new(base_url, String::new())?;
        let request = PairRequest {
            code: code.to_owned(),
            device_name: device_name.to_owned(),
        };
        let response = client
            .agent
            .post(client.url("/api/pair/exchange"))
            .send_json(&request)
            .map_err(transport)?;
        let paired: PairResponse = json(response)?;
        client.token.clone_from(&paired.token);
        Ok((client, paired))
    }

    pub fn base_url(&self) -> &str {
        self.base.as_str()
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base.as_str())
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }

    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let request = self.agent.get(self.url(path));
        let response = request.header("authorization", self.bearer()).call();
        json(response.map_err(transport)?)
    }

    fn delete(&self, path: &str) -> Result<Response<Body>> {
        let request = self.agent.delete(self.url(path));
        let response = request.header("authorization", self.bearer()).call();
        check(response.map_err(transport)?)
    }

    fn post(&self, path: &str, body: &impl Serialize) -> Result<Response<Body>> {
        let request = self.agent.post(self.url(path));
        let response = request
            .header("authorization", self.bearer())
            .send_json(body);
        check(response.map_err(transport)?)
    }

    /// Unauthenticated: sends no token.
    pub fn health(&self) -> Result<Health> {
        let response = self.agent.get(self.url("/api/health")).call();
        json(response.map_err(transport)?)
    }

    pub fn settings(&self) -> Result<Settings> {
        self.get("/api/settings")
    }

    pub fn set_telemetry(&self, enabled: bool) -> Result<Settings> {
        let request = self.agent.put(self.url("/api/settings/telemetry"));
        let response = request
            .header("authorization", self.bearer())
            .send_json(UpdateTelemetry { enabled });
        json(response.map_err(transport)?)
    }

    /// Sets the permission mode new threads start in. Local clients only.
    pub fn set_default_permission_mode(&self, mode: PermissionMode) -> Result<Settings> {
        let body = UpdateDefaultPermissionMode {
            permission_mode: mode,
        };
        self.put("/api/settings/permission-mode", &body)
    }

    /// What new threads of the project at `path` start in.
    pub fn project_permission_mode(&self, path: &str) -> Result<ProjectPermissionMode> {
        let request = self.agent.get(self.url("/api/projects/mode"));
        let response = request
            .query("path", path)
            .header("authorization", self.bearer())
            .call();
        json(response.map_err(transport)?)
    }

    /// Sets, or with `None` removes, a project's default. Local clients only.
    pub fn set_project_permission_mode(
        &self,
        path: &str,
        mode: Option<PermissionMode>,
    ) -> Result<ProjectPermissionMode> {
        let body = UpdateProjectPermissionMode {
            path: path.to_owned(),
            permission_mode: mode,
        };
        self.put("/api/projects/mode", &body)
    }

    /// Changes a thread's permission mode, whether it is planning, or both. A
    /// running agent follows.
    pub fn set_thread_mode(&self, thread_id: &str, update: UpdateThreadMode) -> Result<Thread> {
        let path = format!("/api/threads/{}/mode", segment(thread_id)?);
        self.put(&path, &update)
    }

    pub fn threads(&self) -> Result<Vec<Thread>> {
        self.get("/api/threads")
    }

    pub fn create_thread(&self, title: &str, project_path: &str) -> Result<Thread> {
        let body = CreateThread {
            title: title.to_owned(),
            project_path: project_path.to_owned(),
        };
        json(self.post("/api/threads", &body)?)
    }

    /// Permanently deletes a thread and its messages.
    pub fn delete_thread(&self, thread_id: &str) -> Result<ThreadDeletion> {
        let path = format!("/api/threads/{}", segment(thread_id)?);
        let request = self.agent.delete(self.url(&path));
        let response = request
            .config()
            .timeout_global(Some(AGENT_TIMEOUT))
            .build()
            .header("authorization", self.bearer())
            .call();
        json(response.map_err(transport)?)
    }

    /// Gives a thread a title of the person's choosing.
    pub fn rename_thread(&self, thread_id: &str, title: &str) -> Result<Thread> {
        let path = format!("/api/threads/{}", segment(thread_id)?);
        let body = RenameThread {
            title: title.to_owned(),
        };
        let request = self.agent.patch(self.url(&path));
        let response = request
            .header("authorization", self.bearer())
            .send_json(&body);
        json(response.map_err(transport)?)
    }

    pub fn messages(&self, thread_id: &str) -> Result<Vec<Message>> {
        self.get(&format!("/api/threads/{}/messages", segment(thread_id)?))
    }

    pub fn post_message(&self, thread_id: &str, body: &str) -> Result<Message> {
        let path = format!("/api/threads/{}/messages", segment(thread_id)?);
        let message = PostMessage {
            body: body.to_owned(),
        };
        json(self.post(&path, &message)?)
    }

    pub fn delete_message(&self, thread_id: &str, message_id: &str) -> Result<()> {
        let path = format!(
            "/api/threads/{}/messages/{}",
            segment(thread_id)?,
            segment(message_id)?
        );
        self.delete(&path).map(drop)
    }

    pub fn sessions(&self) -> Result<Vec<Session>> {
        self.get("/api/sessions")
    }

    pub fn start_session(
        &self,
        thread_id: &str,
        agent: AgentKind,
        rows: u16,
        cols: u16,
    ) -> Result<Session> {
        let path = format!("/api/threads/{}/sessions", segment(thread_id)?);
        let request = self.agent.post(self.url(&path));
        let response = request
            .config()
            .timeout_global(Some(AGENT_TIMEOUT))
            .build()
            .header("authorization", self.bearer())
            .send_json(StartSession { agent, rows, cols });
        json(response.map_err(transport)?)
    }

    pub fn send_input(&self, session_id: &str, data: &str) -> Result<()> {
        let path = format!("/api/sessions/{}/input", segment(session_id)?);
        let input = SessionInput {
            data: data.to_owned(),
        };
        self.post(&path, &input).map(drop)
    }

    pub fn resize_session(&self, session_id: &str, rows: u16, cols: u16) -> Result<()> {
        let path = format!("/api/sessions/{}/resize", segment(session_id)?);
        self.post(&path, &SessionSize { rows, cols }).map(drop)
    }

    pub fn kill_session(&self, session_id: &str) -> Result<()> {
        self.delete(&format!("/api/sessions/{}", segment(session_id)?))
            .map(drop)
    }

    /// What an agent session is doing now.
    pub fn agent_state(&self, session_id: &str) -> Result<AgentState> {
        self.get(&format!("/api/sessions/{}/agent", segment(session_id)?))
    }

    /// Sends a prompt to an agent session, saving it as the user's message.
    pub fn prompt(&self, session_id: &str, text: &str) -> Result<Message> {
        let path = format!("/api/sessions/{}/prompt", segment(session_id)?);
        let prompt = AgentPrompt {
            text: text.to_owned(),
        };
        json(self.post(&path, &prompt)?)
    }

    pub fn answer_permission(
        &self,
        session_id: &str,
        request_id: &str,
        choice_id: &str,
    ) -> Result<()> {
        let path = format!(
            "/api/sessions/{}/permissions/{}",
            segment(session_id)?,
            segment(request_id)?
        );
        let answer = PermissionAnswer {
            choice_id: choice_id.to_owned(),
        };
        self.post(&path, &answer).map(drop)
    }

    /// Abandons the agent's turn in progress; the session stays open.
    pub fn cancel_turn(&self, session_id: &str) -> Result<()> {
        let path = format!("/api/sessions/{}/cancel", segment(session_id)?);
        self.post(&path, &()).map(drop)
    }

    fn put<T: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> Result<T> {
        let request = self.agent.put(self.url(path));
        let response = request
            .config()
            .timeout_global(Some(AGENT_TIMEOUT))
            .build()
            .header("authorization", self.bearer())
            .send_json(body);
        json(response.map_err(transport)?)
    }

    /// Switches an agent session to one of the modes in its
    /// [`AgentSettings`]. A permission mode or planning becomes the thread's
    /// choice.
    pub fn set_agent_mode(&self, session_id: &str, mode_id: &str) -> Result<AgentSettings> {
        let path = format!("/api/sessions/{}/mode", segment(session_id)?);
        let body = SetMode {
            mode_id: mode_id.to_owned(),
        };
        self.put(&path, &body)
    }

    /// Chooses a value for one of the session's options, such as its model.
    /// The thread keeps the choice.
    pub fn set_agent_option(
        &self,
        session_id: &str,
        option_id: &str,
        value: &str,
    ) -> Result<AgentSettings> {
        let path = format!("/api/sessions/{}/options", segment(session_id)?);
        let body = SetOption {
            option_id: option_id.to_owned(),
            value: value.to_owned(),
        };
        self.put(&path, &body)
    }

    pub fn start_pairing(&self) -> Result<PairingCode> {
        json(self.post("/api/pair/start", &())?)
    }

    pub fn devices(&self) -> Result<Vec<Device>> {
        self.get("/api/devices")
    }

    pub fn revoke_device(&self, device_id: &str) -> Result<()> {
        self.delete(&format!("/api/devices/{}", segment(device_id)?))
            .map(drop)
    }

    pub fn shutdown(&self) -> Result<()> {
        self.post("/api/shutdown", &()).map(drop)
    }

    /// Tells the daemon that this local app is closing. A daemon started on an
    /// app's behalf then stops as soon as no local event stream is left; any
    /// other keeps running. Call it before dropping the app's [`EventStream`].
    pub fn leave(&self) -> Result<()> {
        let request = self.agent.post(self.url("/api/leave"));
        let response = request
            .config()
            .timeout_global(Some(LEAVE_TIMEOUT))
            .build()
            .header("authorization", self.bearer())
            .send_json(());
        check(response.map_err(transport)?).map(drop)
    }

    /// Opens the live event stream.
    pub fn subscribe(&self) -> Result<EventStream> {
        EventStream::connect(&self.base.websocket("/api/events"), &self.token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_omits_the_token() {
        let client = Client::new("http://127.0.0.1:1", "super-secret").unwrap();
        assert!(!format!("{client:?}").contains("super-secret"));
    }

    #[test]
    fn identifiers_cannot_rewrite_paths() {
        for id in ["", "..", "a/b", "a?x=1", "a%2f"] {
            assert!(segment(id).is_err(), "{id:?} was accepted");
        }
        assert!(segment("0b6f-11").is_ok());
    }
}
