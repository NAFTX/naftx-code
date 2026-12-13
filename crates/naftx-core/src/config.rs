//! `config.toml` in the NAFTX home directory (`~/.config/naftx/` by default).

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::agent::PermissionMode;
use crate::{CoreError, Result, fsutil};

pub const FILE_NAME: &str = "config.toml";
pub const DEFAULT_THEME: &str = "naftx-night";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Opt-in anonymous diagnostics. Off unless the user turns it on.
    pub telemetry_enabled: bool,
    /// Set once the first-boot privacy choice has been recorded.
    pub privacy_prompt_answered: bool,
    pub theme: String,
    /// The permission mode new threads start in, unless their project has its
    /// own.
    pub permission_mode: PermissionMode,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            telemetry_enabled: false,
            privacy_prompt_answered: false,
            theme: DEFAULT_THEME.to_owned(),
            permission_mode: PermissionMode::FullAccess,
        }
    }
}

impl Config {
    /// Reads the config, returning defaults if the file does not exist.
    ///
    /// A malformed file is an error: silently replacing it could discard an
    /// explicit privacy choice.
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|source| CoreError::ConfigParse {
                path: path.to_owned(),
                source: Box::new(source),
            }),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(CoreError::io(path)(err)),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        fsutil::write_private(path, toml::to_string_pretty(self)?.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_private() {
        let config = Config::default();
        assert!(!config.telemetry_enabled);
        assert!(!config.privacy_prompt_answered);
        assert_eq!(config.theme, "naftx-night");
        assert_eq!(config.permission_mode, PermissionMode::FullAccess);
    }

    #[test]
    fn missing_file_and_partial_file_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        assert_eq!(Config::load(&path).unwrap(), Config::default());

        fs::write(&path, "theme = \"naftx-night\"\n").unwrap();
        assert!(!Config::load(&path).unwrap().telemetry_enabled);
    }

    #[test]
    fn round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let config = Config {
            telemetry_enabled: true,
            privacy_prompt_answered: true,
            ..Config::default()
        };
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), config);
    }

    #[test]
    fn corrupt_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        fs::write(&path, "telemetry_enabled = maybe").unwrap();
        assert!(matches!(
            Config::load(&path),
            Err(CoreError::ConfigParse { .. })
        ));
    }
}
