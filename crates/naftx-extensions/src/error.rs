use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, ExtensionError>;

#[derive(Debug, thiserror::Error)]
pub enum ExtensionError {
    #[error("I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid skill {}: {reason}", path.display())]
    InvalidSkill { path: PathBuf, reason: String },
    #[error("invalid MCP config: {0}")]
    InvalidConfig(String),
    #[error(
        "`{0}` looks like a secret and must not be stored in plaintext; \
         declare it with --secret-env and store it in the OS keychain"
    )]
    PlaintextSecret(String),
    #[error("no MCP server named `{0}`")]
    UnknownServer(String),
    #[error("secret `{var}` for MCP server `{server}` is not in the keychain")]
    MissingSecret { server: String, var: String },
    #[error("keychain error: {0}")]
    Keychain(#[from] keyring::Error),
}

impl ExtensionError {
    pub(crate) fn io(path: impl Into<PathBuf>) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.into();
        move |source| Self::Io { path, source }
    }
}
