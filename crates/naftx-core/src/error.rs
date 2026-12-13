use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, CoreError>;

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid config file {}: {source}", path.display())]
    ConfigParse {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },
    #[error("could not serialize config: {0}")]
    ConfigSerialize(#[from] toml::ser::Error),
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("git error: {0}")]
    Git(#[from] git2::Error),
    #[error("terminal error: {0}")]
    Pty(String),
    #[error("{0}")]
    Agent(String),
    #[error("the agent is still working on the last message")]
    Busy,
    #[error("{0} not found")]
    NotFound(&'static str),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error(transparent)]
    Branch(#[from] crate::git::GitError),
    #[error("worktree {} has uncommitted changes", .0.display())]
    DirtyWorktree(PathBuf),
    #[error("project must be trusted before starting an agent: {project_path}")]
    ProjectUntrusted {
        project_path: String,
        inspection: Box<crate::trust::ProjectInspection>,
    },
    #[error(transparent)]
    Trust(#[from] crate::trust::TrustError),
}

impl CoreError {
    pub(crate) fn io(path: impl Into<PathBuf>) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.into();
        move |source| Self::Io { path, source }
    }
}
