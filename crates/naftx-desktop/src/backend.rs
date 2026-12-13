//! The daemon connection, kept on its own thread and fed to the UI as updates.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use naftx_protocol::client::{Client, ClientError, ensure_daemon};
use naftx_protocol::{ServerEvent, Session, Settings, Thread, TrustedProject};

const RETRY_DELAY: Duration = Duration::from_secs(2);

pub enum Update {
    /// A fresh connection with a snapshot. Events follow it.
    Connected {
        client: Client,
        settings: Settings,
        threads: Vec<Thread>,
        sessions: Vec<Session>,
        trusted_projects: Vec<TrustedProject>,
    },
    Event(ServerEvent),
    Disconnected(String),
}

/// The app's hold on the daemon, so that closing the app can let go of it.
#[derive(Clone, Default)]
pub struct Link(Arc<Mutex<Held>>);

#[derive(Default)]
struct Held {
    /// Set while there is a live event stream.
    client: Option<Client>,
    closing: bool,
}

impl Link {
    fn lock(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Call once, as the app quits. A daemon started for the app then stops,
    /// along with its agents; one run from a terminal carries on. Waits for a
    /// connection still being made, so that it is not left behind.
    pub fn close(&self) {
        let client = {
            let mut held = self.lock();
            held.closing = true;
            held.client.take()
        };
        if let Some(client) = client
            && let Err(err) = client.leave()
        {
            eprintln!("naftx-desktop: could not tell the daemon we are closing: {err}");
        }
    }
}

/// Connects, reconnecting for as long as the app is running.
pub fn spawn(home: PathBuf) -> (Receiver<Update>, Link) {
    let (updates, receiver) = async_channel::unbounded();
    let link = Link::default();
    let held = link.clone();
    std::thread::spawn(move || {
        while let Err(err) = follow(&home, &held, &updates) {
            {
                let mut held = held.lock();
                held.client = None;
                if held.closing {
                    break;
                }
            }
            let lost = Update::Disconnected(err.to_string());
            if updates.send_blocking(lost).is_err() {
                break;
            }
            std::thread::sleep(RETRY_DELAY);
        }
    });
    (receiver, link)
}

/// Returns `Ok` only once the app is closing or the UI has gone away.
fn follow(home: &Path, link: &Link, updates: &Sender<Update>) -> Result<(), ClientError> {
    let (client, mut events) = {
        // Held while connecting, which may start a daemon: never once closing.
        let mut held = link.lock();
        if held.closing {
            return Ok(());
        }
        let client = ensure_daemon(home)?;
        // Subscribe before taking the snapshot so that no change is missed.
        let events = client.subscribe()?;
        held.client = Some(client.clone());
        (client, events)
    };
    let connected = Update::Connected {
        settings: client.settings()?,
        threads: client.threads()?,
        sessions: client.sessions()?,
        trusted_projects: client.trusted_projects().unwrap_or_default(),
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
