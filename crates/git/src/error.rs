use std::path::PathBuf;

use thundergit_core::{Text, UiError};

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("git could not be started ({exe}): {source}")]
    Spawn {
        exe: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("git {command} failed{}:\n{output}", code.map(|c| format!(" ({c})")).unwrap_or_default())]
    Failed {
        command: String,
        code: Option<i32>,
        output: String,
    },
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Read(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

impl GitError {
    pub fn read(error: impl std::fmt::Display) -> Self {
        Self::Read(error.to_string())
    }

    /// The text git printed, or the description of the failure.
    pub fn output(&self) -> String {
        match self {
            Self::Failed { output, .. } => output.clone(),
            other => other.to_string(),
        }
    }

    /// Whether git stopped because another process holds the index.
    pub fn index_locked(&self) -> bool {
        let text = self.output();
        text.contains("index.lock") && (text.contains("File exists") || text.contains("exists"))
    }

    pub fn ui(&self, title: Text) -> UiError {
        UiError::new(title, self.output())
    }
}
