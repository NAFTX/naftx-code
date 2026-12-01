//! How local clients find the NAFTX home directory and the running daemon.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::DEFAULT_PORT;

/// Overrides the home directory, for tests and side-by-side installs.
pub const HOME_ENV: &str = "NAFTX_HOME";
pub const PORT_ENV: &str = "NAFTX_PORT";
pub const DAEMON_FILE: &str = "daemon.json";

/// `$NAFTX_HOME`, otherwise `~/.config/naftx` on every platform.
pub fn home_dir() -> Option<PathBuf> {
    match std::env::var_os(HOME_ENV).filter(|value| !value.is_empty()) {
        // The daemon may run from another directory, so pin relative paths.
        Some(value) => std::path::absolute(value).ok(),
        None => std::env::home_dir().map(|home| home.join(".config").join("naftx")),
    }
}

/// `$NAFTX_PORT` if it is a valid port, otherwise [`DEFAULT_PORT`].
pub fn default_port() -> u16 {
    std::env::var(PORT_ENV)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_PORT)
}

/// Written by the running daemon into the home directory, readable only by its
/// owner. Possessing the token is what makes a client "local": connections
/// arriving through a tunnel also come from loopback, so the address proves
/// nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonFile {
    pub pid: u32,
    pub port: u16,
    /// Regenerated on every daemon start.
    pub token: String,
}

impl DaemonFile {
    pub fn read(home: &Path) -> Option<Self> {
        let bytes = std::fs::read(home.join(DAEMON_FILE)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}
