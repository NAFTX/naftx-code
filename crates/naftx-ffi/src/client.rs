use std::sync::Arc;

use naftx_protocol::client::Client;

use crate::records::{
    ChatMessage, DaemonHealth, FfiError, RunningSession, SupportedAgent, ThreadRemoval,
    ThreadSummary,
};

type Result<T> = std::result::Result<T, FfiError>;

/// A connection to one paired daemon.
#[derive(uniffi::Object)]
pub struct NaftxClient {
    inner: Client,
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
