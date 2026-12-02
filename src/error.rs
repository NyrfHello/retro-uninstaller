use std::path::PathBuf;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, RetroError>;

#[derive(Error, Debug)]
pub enum RetroError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Failed to parse config at {path}: {source}")]
    ConfigParse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },

    #[error("Safety guardrail blocked operation on {path}: {reason}")]
    SafetyViolation { path: PathBuf, reason: String },

    #[error("Invalid target '{0}'")]
    InvalidTarget(String),

    #[error("Package manager '{manager}' failed: {message}")]
    PackageManager { manager: String, message: String },

    #[error("Backup failed: {0}")]
    Backup(String),

    #[error("Restore failed: {0}")]
    Restore(String),

    #[error("Target not found: {0}")]
    NotFound(String),

    #[error("Environment error: {0}")]
    Environment(String),
}

impl RetroError {
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::SafetyViolation { .. } | Self::InvalidTarget(_) => 2,
            _ => 1,
        }
    }
}
