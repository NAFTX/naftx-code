//! When a daemon stops because no app is using it.
//!
//! A daemon started on an app's behalf must not linger unnoticed. It stops as
//! soon as the last app closes, and after a while without any app, which covers
//! an app that crashed or never arrived. One run from a terminal, as on a
//! server, runs until it is told to stop.
//!
//! Only apps on this machine count. A paired phone never keeps a daemon alive.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::watch;

use super::AppState;

#[derive(Default)]
pub(crate) struct Lifetime {
    state: Mutex<State>,
    /// Event streams held open with the local token. Changed only while
    /// `state` is locked.
    apps: watch::Sender<usize>,
}

#[derive(Default)]
struct State {
    /// How long to wait for an app. `None` for a daemon that stays up.
    idle_limit: Option<Duration>,
    /// An app has said it is closing, and none has arrived since.
    left: bool,
}

impl Lifetime {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn stop_with_apps(&self, idle_limit: Duration) {
        self.lock().idle_limit = Some(idle_limit);
    }
}

/// Applies a change, then stops the daemon at once if the last app has closed.
fn update(state: &AppState, change: impl FnOnce(&mut State, &watch::Sender<usize>)) {
    let apps = &state.lifetime.apps;
    let mut lifetime = state.lifetime.lock();
    change(&mut lifetime, apps);
    if lifetime.idle_limit.is_some() && lifetime.left && *apps.borrow() == 0 {
        state.shutdown.send_replace(true);
    }
}

/// A local app has announced that it is closing. It drops its stream next.
pub(super) fn leave(state: &AppState) {
    update(state, |lifetime, _| lifetime.left = true);
}

/// Resolves once a daemon that stops with its apps has had none for its whole
/// idle limit. Never resolves for any other.
pub(super) async fn idle(state: &AppState) {
    let Some(limit) = state.lifetime.lock().idle_limit else {
        return std::future::pending().await;
    };
    let mut apps = state.lifetime.apps.subscribe();
    loop {
        if apps.wait_for(|count| *count == 0).await.is_err() {
            return;
        }
        let arrival = async { apps.wait_for(|count| *count > 0).await.is_ok() };
        if !matches!(tokio::time::timeout(limit, arrival).await, Ok(true)) {
            return;
        }
    }
}

/// One local event stream, for as long as this value lives.
pub(super) struct Present(Arc<AppState>);

impl Present {
    pub(super) fn new(state: Arc<AppState>) -> Self {
        update(&state, |lifetime, apps| {
            lifetime.left = false;
            apps.send_modify(|count| *count += 1);
        });
        Self(state)
    }
}

impl Drop for Present {
    fn drop(&mut self) {
        update(&self.0, |_, apps| apps.send_modify(|count| *count -= 1));
    }
}
