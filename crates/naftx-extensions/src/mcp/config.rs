//! `mcp.toml`: server definitions without any secret values.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{ExtensionError, Result};

pub const CONFIG_FILE: &str = "mcp.toml";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServer {
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Names of variables whose values live in the OS keychain.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub secret_env: BTreeSet<String>,
    /// Non-secret variables, stored as written.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfig {
    #[serde(default)]
    pub servers: BTreeMap<String, McpServer>,
}

fn valid_server_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Heuristic guard against pasting credentials into the plaintext file. It
/// cannot recognize every secret, notably one passed as a command argument.
fn looks_secret(key: &str, value: &str) -> bool {
    let key = key.to_ascii_uppercase();
    let by_name = ["TOKEN", "SECRET", "PASSWORD", "PASSWD", "CREDENTIAL"]
        .iter()
        .any(|marker| key.contains(marker))
        || key.ends_with("KEY");
    // A URL carrying `user:password@`.
    let by_value = value.split_once("://").is_some_and(|(_, rest)| {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        authority
            .rsplit_once('@')
            .is_some_and(|(userinfo, _)| userinfo.contains(':'))
    });
    by_name || by_value
}

impl McpConfig {
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => {
                toml::from_str(&text).map_err(|err| ExtensionError::InvalidConfig(err.to_string()))
            }
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(ExtensionError::io(path)(err)),
        }
    }

    /// Validates every server before writing, so a secret is never persisted.
    pub fn save(&self, path: &Path) -> Result<()> {
        for (name, server) in &self.servers {
            validate(name, server)?;
        }
        let text = toml::to_string_pretty(self)
            .map_err(|err| ExtensionError::InvalidConfig(err.to_string()))?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(ExtensionError::io(parent))?;
        }
        fs::write(path, text).map_err(ExtensionError::io(path))
    }

    pub fn add(&mut self, name: &str, server: McpServer) -> Result<()> {
        validate(name, &server)?;
        if self.servers.contains_key(name) {
            return Err(ExtensionError::InvalidConfig(format!(
                "server `{name}` already exists"
            )));
        }
        self.servers.insert(name.to_owned(), server);
        Ok(())
    }

    pub fn server(&self, name: &str) -> Result<&McpServer> {
        self.servers
            .get(name)
            .ok_or_else(|| ExtensionError::UnknownServer(name.to_owned()))
    }

    pub fn remove(&mut self, name: &str) -> Result<McpServer> {
        self.servers
            .remove(name)
            .ok_or_else(|| ExtensionError::UnknownServer(name.to_owned()))
    }
}

fn validate(name: &str, server: &McpServer) -> Result<()> {
    if !valid_server_name(name) {
        return Err(ExtensionError::InvalidConfig(format!(
            "invalid server name `{name}`"
        )));
    }
    if server.command.trim().is_empty() {
        return Err(ExtensionError::InvalidConfig(
            "command must not be empty".into(),
        ));
    }
    match server.env.iter().find(|(k, v)| looks_secret(k, v)) {
        Some((key, _)) => Err(ExtensionError::PlaintextSecret(key.clone())),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(env: &[(&str, &str)]) -> McpServer {
        McpServer {
            command: "npx".into(),
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..McpServer::default()
        }
    }

    #[test]
    fn refuses_plaintext_secrets() {
        let mut config = McpConfig::default();
        for env in [
            ("GITHUB_TOKEN", "x"),
            ("OPENAI_API_KEY", "x"),
            ("db_password", "x"),
            ("DATABASE_URL", "postgres://me:hunter2@db/app"),
        ] {
            assert!(
                matches!(
                    config.add("s", server(&[env])),
                    Err(ExtensionError::PlaintextSecret(_))
                ),
                "{env:?} was accepted"
            );
        }
        config
            .add(
                "s",
                server(&[("BASE_URL", "https://example.invalid/a@b:c")]),
            )
            .unwrap();
    }

    #[test]
    fn save_revalidates_directly_edited_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        let mut config = McpConfig::default();
        config
            .servers
            .insert("s".into(), server(&[("API_TOKEN", "x")]));
        assert!(config.save(&path).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn round_trips_with_secret_names_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        let mut config = McpConfig::default();
        let mut entry = server(&[("LOG_LEVEL", "info")]);
        entry.secret_env.insert("GITHUB_TOKEN".into());
        config.add("github", entry).unwrap();
        config.save(&path).unwrap();
        assert_eq!(McpConfig::load(&path).unwrap(), config);
    }
}
