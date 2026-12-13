use std::sync::Arc;

use naftx_protocol::client::Client;

use crate::records::{
    AgentControls, AgentSnapshot, ChatMessage, DaemonHealth, FfiError, PermissionLevel,
    ProjectInspection, ProjectPermission, RunningSession, SupportedAgent, ThreadRemoval,
    ThreadSummary, TrustedProject,
};

type Result<T> = std::result::Result<T, FfiError>;

/// A connection to one paired daemon.
#[derive(uniffi::Object)]
pub struct NaftxClient {
    pub(crate) inner: Client,
    token: String,
}

#[uniffi::export]
impl NaftxClient {
    /// Resumes a session with a token saved from an earlier pairing.
    #[uniffi::constructor]
    pub fn new(base_url: String, token: String) -> Result<Arc<Self>> {
        let inner = Client::new(&base_url, token.clone())?;
        Ok(Arc::new(Self { inner, token }))
    }

    /// Redeems the code from a scanned QR code.
    #[uniffi::constructor]
    pub fn pair(base_url: String, code: String, device_name: String) -> Result<Arc<Self>> {
        let (inner, paired) = Client::pair(&base_url, &code, &device_name)?;
        Ok(Arc::new(Self {
            inner,
            token: paired.token,
        }))
    }

    /// The secret to keep in the platform's secure storage.
    pub fn session_token(&self) -> String {
        self.token.clone()
    }

    pub fn health(&self) -> Result<DaemonHealth> {
        Ok(self.inner.health()?.into())
    }

    /// The permission mode new threads start in, unless their project has its
    /// own.
    pub fn default_permission_mode(&self) -> Result<PermissionLevel> {
        Ok(self.inner.settings()?.default_permission_mode.into())
    }

    /// Local clients only.
    pub fn set_default_permission_mode(&self, mode: PermissionLevel) -> Result<()> {
        self.inner.set_default_permission_mode(mode.into())?;
        Ok(())
    }

    pub fn project_permission_mode(&self, path: String) -> Result<ProjectPermission> {
        Ok(self.inner.project_permission_mode(&path)?.into())
    }

    /// Sets, or with no mode removes, a project's default. Local clients only.
    pub fn set_project_permission_mode(
        &self,
        path: String,
        mode: Option<PermissionLevel>,
    ) -> Result<ProjectPermission> {
        let mode = mode.map(Into::into);
        Ok(self.inner.set_project_permission_mode(&path, mode)?.into())
    }

    /// Changes a thread's permission mode, whether it is planning, or both.
    pub fn set_thread_mode(
        &self,
        thread_id: String,
        permission_mode: Option<PermissionLevel>,
        plan: Option<bool>,
    ) -> Result<ThreadSummary> {
        let update = naftx_protocol::UpdateThreadMode {
            permission_mode: permission_mode.map(Into::into),
            plan,
        };
        Ok(self.inner.set_thread_mode(&thread_id, update)?.into())
    }

    pub fn list_threads(&self) -> Result<Vec<ThreadSummary>> {
        Ok(self.inner.threads()?.into_iter().map(Into::into).collect())
    }

    pub fn create_thread(&self, title: String, project_path: String) -> Result<ThreadSummary> {
        Ok(self.inner.create_thread(&title, &project_path)?.into())
    }

    /// Permanently deletes the thread and its messages.
    pub fn delete_thread(&self, thread_id: String) -> Result<ThreadRemoval> {
        Ok(self.inner.delete_thread(&thread_id)?.into())
    }

    pub fn rename_thread(&self, thread_id: String, title: String) -> Result<ThreadSummary> {
        Ok(self.inner.rename_thread(&thread_id, &title)?.into())
    }

    pub fn list_messages(&self, thread_id: String) -> Result<Vec<ChatMessage>> {
        let messages = self.inner.messages(&thread_id)?;
        Ok(messages.into_iter().map(Into::into).collect())
    }

    pub fn post_message(&self, thread_id: String, body: String) -> Result<ChatMessage> {
        Ok(self.inner.post_message(&thread_id, &body)?.into())
    }

    pub fn delete_message(&self, thread_id: String, message_id: String) -> Result<()> {
        Ok(self.inner.delete_message(&thread_id, &message_id)?)
    }

    /// Every running session on the daemon.
    pub fn list_sessions(&self) -> Result<Vec<RunningSession>> {
        Ok(self.inner.sessions()?.into_iter().map(Into::into).collect())
    }

    pub fn start_session(
        &self,
        thread_id: String,
        agent: SupportedAgent,
        rows: u16,
        cols: u16,
    ) -> Result<RunningSession> {
        let session = self
            .inner
            .start_session(&thread_id, agent.into(), rows, cols)?;
        Ok(session.into())
    }

    pub fn send_input(&self, session_id: String, data: String) -> Result<()> {
        Ok(self.inner.send_input(&session_id, &data)?)
    }

    pub fn stop_session(&self, session_id: String) -> Result<()> {
        Ok(self.inner.kill_session(&session_id)?)
    }

    /// What an agent session is doing now.
    pub fn agent_snapshot(&self, session_id: String) -> Result<AgentSnapshot> {
        Ok(self.inner.agent_state(&session_id)?.into())
    }

    /// Sends a prompt to an agent session.
    pub fn send_prompt(&self, session_id: String, text: String) -> Result<ChatMessage> {
        Ok(self.inner.prompt(&session_id, &text)?.into())
    }

    pub fn answer_approval(
        &self,
        session_id: String,
        request_id: String,
        choice_id: String,
    ) -> Result<()> {
        Ok(self
            .inner
            .answer_permission(&session_id, &request_id, &choice_id)?)
    }

    /// Switches an agent session to one of its modes. The thread keeps it.
    pub fn set_agent_mode(&self, session_id: String, mode_id: String) -> Result<AgentControls> {
        Ok(self.inner.set_agent_mode(&session_id, &mode_id)?.into())
    }

    /// Chooses a value for one of the session's options, such as its model.
    /// The thread keeps it.
    pub fn set_agent_option(
        &self,
        session_id: String,
        option_id: String,
        value: String,
    ) -> Result<AgentControls> {
        Ok(self
            .inner
            .set_agent_option(&session_id, &option_id, &value)?
            .into())
    }

    /// Abandons the agent's turn in progress; the session stays open.
    pub fn cancel_turn(&self, session_id: String) -> Result<()> {
        Ok(self.inner.cancel_turn(&session_id)?)
    }

    pub fn list_trusted_projects(&self) -> Result<Vec<TrustedProject>> {
        Ok(self
            .inner
            .trusted_projects()?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn inspect_project(&self, project_path: String) -> Result<ProjectInspection> {
        Ok(self.inner.inspect_project(&project_path)?.into())
    }

    pub fn trust_project(&self, project_path: String) -> Result<TrustedProject> {
        Ok(self.inner.trust_project(&project_path)?.into())
    }

    pub fn revoke_project_trust(&self, project_path: String) -> Result<()> {
        Ok(self.inner.revoke_project_trust(&project_path)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_cleartext_remote_addresses() {
        let result = NaftxClient::new("http://example.com".into(), "token".into());
        assert!(matches!(result, Err(FfiError::InvalidAddress(_))));
    }

    #[test]
    fn keeps_the_token_for_secure_storage() {
        let client = NaftxClient::new("http://127.0.0.1:1".into(), "token".into()).unwrap();
        assert_eq!(client.session_token(), "token");
        assert!(matches!(client.health(), Err(FfiError::Connection(_))));
    }
}
