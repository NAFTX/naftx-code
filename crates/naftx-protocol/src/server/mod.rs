//! `naftxd`: the HTTP/WebSocket face of [`naftx_core::daemon::Engine`].
//!
//! The listener is always `127.0.0.1`; there is deliberately no option to bind
//! another address. Remote access is by the user's own tunnel, and every API
//! call needs a token regardless of where it appears to come from.

mod auth;
mod convert;
mod error;
mod git;
mod lifetime;
mod modes;
mod pwa;
mod routes;
mod trust;
mod ws;

use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use naftx_core::agent::{AgentBackend, BundledAdapters};
use naftx_core::daemon::Engine;
use naftx_core::{CoreError, fsutil};
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::discovery::{DAEMON_FILE, DaemonFile};

/// How long open requests may take to finish during shutdown.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
/// How long a daemon started for an app waits without one before stopping.
const APP_IDLE_LIMIT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("could not listen on 127.0.0.1:{port} (is naftxd already running?): {source}")]
    Bind { port: u16, source: std::io::Error },
    #[error(transparent)]
    Core(#[from] CoreError),
    #[error("could not generate a random token: {0}")]
    Random(String),
    #[error("server error: {0}")]
    Io(#[from] std::io::Error),
}

pub(crate) struct AppState {
    pub(crate) engine: Arc<Engine>,
    pub(crate) auth: auth::Auth,
    /// Becomes `true` once shutdown has been requested.
    pub(crate) shutdown: watch::Sender<bool>,
    pub(crate) lifetime: lifetime::Lifetime,
}

/// A bound daemon that has published its [`DaemonFile`] but is not yet serving.
pub struct Daemon {
    listener: TcpListener,
    address: SocketAddr,
    state: Arc<AppState>,
    home: PathBuf,
    token: String,
}

impl Daemon {
    /// `port` 0 picks a free port.
    pub async fn bind(home: &Path, port: u16) -> Result<Self, ServerError> {
        Self::bind_with(home, port, Arc::new(BundledAdapters)).await
    }

    /// Like [`Daemon::bind`], reaching agents through `backend`.
    pub async fn bind_with(
        home: &Path,
        port: u16,
        backend: Arc<dyn AgentBackend>,
    ) -> Result<Self, ServerError> {
        // Bind first: a second daemon must fail before it touches any state.
        let requested = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        let listener = TcpListener::bind(requested)
            .await
            .map_err(|source| ServerError::Bind { port, source })?;
        let address = listener.local_addr()?;
        let engine = Arc::new(Engine::open_with(home, backend)?);

        let token = auth::random_token()?;
        let file = DaemonFile {
            pid: std::process::id(),
            port: address.port(),
            token: token.clone(),
        };
        let contents = serde_json::to_vec(&file).map_err(std::io::Error::other)?;
        fsutil::write_private(&home.join(DAEMON_FILE), &contents)?;

        let state = Arc::new(AppState {
            engine,
            auth: auth::Auth::new(&token),
            shutdown: watch::Sender::new(false),
            lifetime: lifetime::Lifetime::default(),
        });
        Ok(Self {
            listener,
            address,
            state,
            home: home.to_owned(),
            token,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    /// Marks a daemon that was started on an app's behalf: it stops when the
    /// last local app closes, or after `idle_limit` without one. Without this
    /// it runs until told to stop.
    pub fn stop_with_apps(self, idle_limit: Duration) -> Self {
        self.state.lifetime.stop_with_apps(idle_limit);
        self
    }

    /// Serves until `shutdown` resolves or a local client asks the daemon to stop.
    pub async fn run(
        self,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<(), ServerError> {
        let Self {
            listener,
            state,
            home,
            token,
            ..
        } = self;

        // A no-op unless the user has opted in. Never delays serving.
        let engine = state.engine.clone();
        tokio::task::spawn_blocking(move || {
            let do_not_track = std::env::var_os("DO_NOT_TRACK");
            if let Err(err) = engine.report_startup(do_not_track.as_deref()) {
                eprintln!("naftxd: diagnostics skipped: {err}");
            }
        });

        let stop = state.shutdown.clone();
        tokio::spawn(async move {
            shutdown.await;
            stop.send_replace(true);
        });
        let unused = state.clone();
        tokio::spawn(async move {
            lifetime::idle(&unused).await;
            unused.shutdown.send_replace(true);
        });

        let router = routes::router(state.clone());
        let mut graceful = state.shutdown.subscribe();
        let server = axum::serve(listener, router).with_graceful_shutdown(async move {
            let _ = graceful.wait_for(|stop| *stop).await;
        });
        let mut forced = state.shutdown.subscribe();
        let served = tokio::select! {
            result = server => result,
            () = async {
                let _ = forced.wait_for(|stop| *stop).await;
                tokio::time::sleep(SHUTDOWN_GRACE).await;
            } => Ok(()),
        };

        // Withdraw our own discovery file, not one written by a successor.
        if DaemonFile::read(&home).is_some_and(|file| file.token == token) {
            let _ = std::fs::remove_file(home.join(DAEMON_FILE));
        }
        let engine = state.engine.clone();
        let _ = tokio::task::spawn_blocking(move || engine.shutdown()).await;
        Ok(served?)
    }
}

async fn termination_signal() {
    let interrupt = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => tokio::select! {
                () = interrupt => {}
                _ = terminate.recv() => {}
            },
            Err(_) => interrupt.await,
        }
    }
    #[cfg(not(unix))]
    interrupt.await;
}

/// Runs the daemon in the foreground until interrupted or told to stop.
/// With `with_apps`, it also stops once no local app is using it.
pub fn run_blocking(home: &Path, port: u16, with_apps: bool) -> Result<(), ServerError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut daemon = Daemon::bind(home, port).await?;
        if with_apps {
            daemon = daemon.stop_with_apps(APP_IDLE_LIMIT);
        }
        println!("naftxd listening on http://{}", daemon.local_addr());
        daemon.run(termination_signal()).await
    })
}
