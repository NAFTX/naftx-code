//! The live event WebSocket.

use std::net::TcpStream;
use std::time::Duration;

use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use super::{ClientError, Result, transport};
use crate::{ClientMessage, ServerEvent};

pub struct EventStream {
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
}

impl EventStream {
    pub(super) fn connect(url: &str, token: &str) -> Result<Self> {
        // No redirects: the token must go only to the configured daemon.
        let (socket, _) =
            tungstenite::client::connect_with_config(url, None, 0).map_err(transport)?;
        let mut stream = Self { socket };
        stream.send(&ClientMessage::Authenticate {
            token: token.to_owned(),
        })?;
        match stream.next_event()? {
            ServerEvent::Ready { .. } => Ok(stream),
            ServerEvent::Error { error } => Err(ClientError::Api {
                status: 401,
                code: error.code,
                message: error.message,
                untrusted: None,
            }),
            other => Err(ClientError::Protocol(format!("expected ready: {other:?}"))),
        }
    }

    pub fn send(&mut self, message: &ClientMessage) -> Result<()> {
        let text =
            serde_json::to_string(message).map_err(|err| ClientError::Protocol(err.to_string()))?;
        self.socket.send(Message::text(text)).map_err(transport)
    }

    /// Limits how long [`next_event`](Self::next_event) waits; `None` waits
    /// forever. A read that times out fails instead of blocking.
    pub fn set_read_timeout(&mut self, timeout: Option<Duration>) -> Result<()> {
        let tcp = match self.socket.get_ref() {
            MaybeTlsStream::Plain(tcp) => tcp,
            MaybeTlsStream::Rustls(tls) => tls.get_ref(),
            _ => return Err(ClientError::Protocol("unsupported event transport".into())),
        };
        tcp.set_read_timeout(timeout)
            .map_err(|err| transport(err.to_string()))
    }

    /// Blocks until the next event. Unknown event types from a newer daemon are
    /// skipped.
    pub fn next_event(&mut self) -> Result<ServerEvent> {
        loop {
            match self.socket.read().map_err(transport)? {
                Message::Text(text) => {
                    if let Ok(event) = serde_json::from_str(text.as_str()) {
                        return Ok(event);
                    }
                }
                Message::Close(_) => return Err(transport("connection closed")),
                _ => {}
            }
        }
    }
}
