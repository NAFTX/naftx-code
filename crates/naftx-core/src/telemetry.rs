//! Opt-in diagnostics: the only code in NAFTX Code that reports to a remote host.
//!
//! Audit notes. Nothing is read, written or sent unless all of these hold:
//! `telemetry_enabled` is true, `DO_NOT_TRACK` is not `1`, and an endpoint was
//! compiled in via `NAFTX_TELEMETRY_ENDPOINT` (unset by default).
//! [`Report`] is the entire payload. This file stays under 150 lines.

use std::ffi::OsStr;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{Result, fsutil};

pub const ENDPOINT: Option<&str> = option_env!("NAFTX_TELEMETRY_ENDPOINT");
const ID_FILE: &str = "install_id";
const SALT_FILE: &str = "daily_salt";

#[derive(Debug, Serialize)]
pub struct Report {
    /// Hash of a random install UUID and a random salt that changes daily.
    pub daily_id: String,
    pub event: &'static str,
    pub version: &'static str,
    pub os: &'static str,
    pub arch: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Disabled,
    DoNotTrack,
    NoEndpoint,
    Sent,
    /// The request failed. Diagnostics are best effort and are not retried.
    Failed,
}

/// Days since the Unix epoch (UTC).
pub fn today() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs() / 86_400)
}

pub fn report_startup(
    home: &Path,
    enabled: bool,
    do_not_track: Option<&OsStr>,
    endpoint: Option<&str>,
    day: u64,
) -> Result<Outcome> {
    if !enabled {
        return Ok(Outcome::Disabled);
    }
    if do_not_track.is_some_and(|value| value == "1") {
        return Ok(Outcome::DoNotTrack);
    }
    // Plain HTTP is accepted only for a collector on this machine.
    let secure = |url: &&str| url.starts_with("https://") || url.starts_with("http://127.0.0.1:");
    let Some(url) = endpoint.filter(secure) else {
        return Ok(Outcome::NoEndpoint);
    };
    let report = Report {
        daily_id: daily_id(home, day)?,
        event: "daemon_start",
        version: env!("CARGO_PKG_VERSION"),
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
    };
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(5)))
        .max_redirects(0);
    let agent: ureq::Agent = config.build().into();
    Ok(match agent.post(url).send_json(&report) {
        Ok(_) => Outcome::Sent,
        Err(_) => Outcome::Failed,
    })
}

/// Removes the local identifiers. Called when the user turns diagnostics off.
pub fn purge(home: &Path) -> Result<()> {
    for name in [ID_FILE, SALT_FILE] {
        let path = home.join(name);
        match std::fs::remove_file(&path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                return Err(crate::CoreError::io(path)(err));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Stable within one day, unlinkable across days because old salts are discarded.
/// Derived only from random values in `home`; no other tool's files are read.
fn daily_id(home: &Path, day: u64) -> Result<String> {
    let id_path = home.join(ID_FILE);
    let stored = std::fs::read_to_string(&id_path).ok();
    let install = match stored.and_then(|s| Uuid::parse_str(s.trim()).ok()) {
        Some(id) => id,
        None => {
            let id = Uuid::new_v4();
            fsutil::write_private(&id_path, id.to_string().as_bytes())?;
            id
        }
    };
    let salt_path = home.join(SALT_FILE);
    let prefix = format!("{day}:");
    let stored = std::fs::read_to_string(&salt_path).ok();
    let salt = match stored.filter(|s| s.starts_with(&prefix)) {
        Some(salt) => salt,
        None => {
            let salt = format!("{prefix}{}", Uuid::new_v4().simple());
            fsutil::write_private(&salt_path, salt.as_bytes())?;
            salt
        }
    };
    let digest = Sha256::new().chain_update(install).chain_update(salt);
    Ok(digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
