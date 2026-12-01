//! One long-lived stdio child per MCP server, shared by all callers.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use super::{McpServer, SecretStore};
use crate::{ExtensionError, Result};

#[derive(Debug, Default)]
pub struct McpPool {
    children: HashMap<String, Child>,
}

/// Builds the child command. Secrets are read from the store here and exist only
/// in the environment handed to the child.
fn command(name: &str, server: &McpServer, secrets: &dyn SecretStore) -> Result<Command> {
    let mut command = Command::new(resolve_program(&server.command));
    command.args(&server.args).envs(&server.env);
    for var in &server.secret_env {
        let value = secrets
            .get(name, var)?
            .ok_or_else(|| ExtensionError::MissingSecret {
                server: name.to_owned(),
                var: var.clone(),
            })?;
        command.env(var, value);
    }
    Ok(command)
}

/// `Command` on Windows only finds `.exe` files, but most MCP launchers are
/// batch shims such as `npx.cmd`.
fn resolve_program(program: &str) -> PathBuf {
    let direct = PathBuf::from(program);
    if cfg!(windows) && direct.extension().is_none() && direct.components().count() == 1 {
        let search = std::env::var_os("PATH").unwrap_or_default();
        for dir in std::env::split_paths(&search) {
            for extension in ["exe", "cmd", "bat"] {
                let candidate = dir.join(program).with_extension(extension);
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
    }
    direct
}

impl McpPool {
    /// Returns the running child for `name`, starting it if it is not running.
    pub fn get_or_spawn(
        &mut self,
        name: &str,
        server: &McpServer,
        secrets: &dyn SecretStore,
    ) -> Result<&mut Child> {
        let alive = self
            .children
            .get_mut(name)
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)));
        if !alive {
            let child = command(name, server, secrets)?
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(ExtensionError::io(&server.command))?;
            self.children.insert(name.to_owned(), child);
        }
        self.children
            .get_mut(name)
            .ok_or_else(|| ExtensionError::UnknownServer(name.to_owned()))
    }

    pub fn stop(&mut self, name: &str) {
        if let Some(mut child) = self.children.remove(name) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub fn stop_all(&mut self) {
        let names: Vec<_> = self.children.keys().cloned().collect();
        for name in names {
            self.stop(&name);
        }
    }
}

impl Drop for McpPool {
    fn drop(&mut self) {
        self.stop_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::MemoryStore;
    use std::io::Read;

    fn echo_secret() -> McpServer {
        let (program, args) = if cfg!(windows) {
            ("cmd.exe", ["/C", "echo %NAFTX_TEST_TOKEN%"])
        } else {
            ("sh", ["-c", "echo $NAFTX_TEST_TOKEN"])
        };
        McpServer {
            command: program.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            secret_env: ["NAFTX_TEST_TOKEN".to_owned()].into(),
            ..McpServer::default()
        }
    }

    #[test]
    fn injects_keychain_secrets_into_the_child_only() {
        let store = MemoryStore::default();
        store
            .set("demo", "NAFTX_TEST_TOKEN", "s3cr3t-value")
            .unwrap();
        let mut pool = McpPool::default();

        let child = pool.get_or_spawn("demo", &echo_secret(), &store).unwrap();
        let mut output = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut output)
            .unwrap();

        assert_eq!(output.trim(), "s3cr3t-value");
        assert!(std::env::var_os("NAFTX_TEST_TOKEN").is_none());
    }

    #[test]
    fn reuses_a_running_child_and_replaces_an_exited_one() {
        let (program, args) = if cfg!(windows) {
            ("cmd.exe", vec!["/Q".to_owned(), "/K".to_owned()])
        } else {
            ("cat", Vec::new())
        };
        let server = McpServer {
            command: program.into(),
            args,
            ..McpServer::default()
        };
        let store = MemoryStore::default();
        let mut pool = McpPool::default();

        let first = pool.get_or_spawn("s", &server, &store).unwrap().id();
        assert_eq!(pool.get_or_spawn("s", &server, &store).unwrap().id(), first);
        let child = pool.get_or_spawn("s", &server, &store).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_ne!(pool.get_or_spawn("s", &server, &store).unwrap().id(), first);
    }

    #[test]
    fn missing_secret_prevents_spawning() {
        let mut pool = McpPool::default();
        let result = pool.get_or_spawn("demo", &echo_secret(), &MemoryStore::default());
        assert!(matches!(result, Err(ExtensionError::MissingSecret { .. })));
    }
}
