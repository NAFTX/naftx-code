//! Finding, and if necessary starting, the daemon on this machine.

use std::env::consts::EXE_SUFFIX;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use super::{Client, ClientError, Result, spawn_detached};
use crate::discovery::{DaemonFile, HOME_ENV};
use crate::{PROTOCOL_VERSION, SERVICE_NAME};

const START_TIMEOUT: Duration = Duration::from_secs(10);

fn unavailable(reason: impl Into<String>) -> ClientError {
    ClientError::Unavailable(reason.into())
}

/// Connects to the daemon recorded in `home`, verifying that it is the one that
/// issued the recorded token.
pub fn connect_local(home: &Path) -> Result<Client> {
    let file = DaemonFile::read(home).ok_or_else(|| unavailable("it is not running"))?;
    let client = Client::new(&file.base_url(), file.token.clone())?;
    // Identify the listener before presenting the token to it.
    let health = client.health()?;
    if health.service != SERVICE_NAME {
        return Err(unavailable("another service is using its port"));
    }
    if health.protocol_version != PROTOCOL_VERSION {
        return Err(unavailable(format!(
            "version {} speaks protocol {}, this client speaks {PROTOCOL_VERSION}",
            health.version, health.protocol_version
        )));
    }
    client.settings()?;
    Ok(client)
}

/// Like [`connect_local`], but starts the daemon first if it is not running.
pub fn ensure_daemon(home: &Path) -> Result<Client> {
    match connect_local(home) {
        Ok(client) => return Ok(client),
        // A reachable but incompatible daemon must not be duplicated.
        Err(err @ ClientError::Unavailable(_)) if DaemonFile::read(home).is_some() => {
            return Err(err);
        }
        Err(_) => {}
    }
    let mut child = spawn(home)?;
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        std::thread::sleep(Duration::from_millis(100));
        match connect_local(home) {
            Ok(client) => return Ok(client),
            Err(err) => {
                if let Ok(Some(status)) = child.try_wait() {
                    return Err(unavailable(format!(
                        "it exited during startup ({status}); run `naftx daemon` to see why"
                    )));
                }
                if Instant::now() >= deadline {
                    return Err(err);
                }
            }
        }
    }
}

/// `naftxd` or `naftx daemon` beside the current executable, then `PATH`.
fn candidates() -> Vec<(PathBuf, &'static [&'static str])> {
    let mut found: Vec<(PathBuf, &'static [&'static str])> = Vec::new();
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_owned));
    if let Some(dir) = beside {
        for (name, args) in [("naftxd", &[][..]), ("naftx", &["daemon"][..])] {
            let path = dir.join(format!("{name}{EXE_SUFFIX}"));
            if path.is_file() {
                found.push((path, args));
            }
        }
    }
    found.push((PathBuf::from("naftxd"), &[]));
    found
}

fn spawn(home: &Path) -> Result<Child> {
    let mut failure = String::new();
    for (program, args) in candidates() {
        let mut command = Command::new(&program);
        // `--managed`: started on our behalf, so it stops when the apps close.
        command.args(args).arg("--managed").env(HOME_ENV, home);
        // Detached from this console, to outlive a short command that opens
        // an app. If none connects, it stops by itself.
        match spawn_detached(&mut command) {
            Ok(child) => return Ok(child),
            Err(err) => failure = format!("could not run {}: {err}", program.display()),
        }
    }
    Err(unavailable(failure))
}
