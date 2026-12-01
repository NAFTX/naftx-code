//! The daemon connection, kept on its own thread and fed to the UI as updates.

use std::path::{Path, PathBuf};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use naftx_protocol::client::{Client, ClientError, ensure_daemon};
use naftx_protocol::{ServerEvent, Session, Settings, Thread};

const RETRY_DELAY: Duration = Duration::from_secs(2);

pub enum Update {
    /// A fresh connection with a snapshot. Events follow it.
    Connected {
        client: Client,
        settings: Settings,
        threads: Vec<Thread>,
        sessions: Vec<Session>,
    },
    Event(ServerEvent),
    Disconnected(String),
}

/// Connects, reconnecting for as long as the receiver is alive.
pub fn spawn(home: PathBuf) -> Receiver<Update> {
    let (updates, receiver) = async_channel::unbounded();
    std::thread::spawn(move || {
        while let Err(err) = follow(&home, &updates) {
            let lost = Update::Disconnected(err.to_string());
            if updates.send_blocking(lost).is_err() {
                break;
            }
            std::thread::sleep(RETRY_DELAY);
        }
    });
    receiver
}

/// Returns `Ok` only once the UI has gone away.
fn follow(home: &Path, updates: &Sender<Update>) -> Result<(), ClientError> {
    let client = ensure_daemon(home)?;
    // Subscribe before taking the snapshot so that no change is missed.
    let mut events = client.subscribe()?;
    let connected = Update::Connected {
        settings: client.settings()?,
        threads: client.threads()?,
        sessions: client.sessions()?,
        client,
    };
    if updates.send_blocking(connected).is_err() {
        return Ok(());
    }
    loop {
        let event = events.next_event()?;
        if updates.send_blocking(Update::Event(event)).is_err() {
            return Ok(());
        }
    }
}
