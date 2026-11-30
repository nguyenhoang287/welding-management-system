use std::path::PathBuf;

use wms_core::manager::ConfigError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Database(#[from] rusqlite::Error),
    // The PostgreSQL backend (sqlx). Kept transparent like the rusqlite one so
    // callers that only format the error (UI, CLI) see the driver message.
    #[error(transparent)]
    DatabaseSqlx(#[from] sqlx_core::error::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Time(#[from] chrono::ParseError),
    #[error("The admin session has expired or was revoked.")]
    SessionInvalid,
    #[error("No remembered manager session exists.")]
    CredentialNotFound,
    #[error("{0}")]
    Message(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<&str> for Error {
    fn from(message: &str) -> Self {
        Self::Message(message.into())
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

pub fn config_file_in(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join(crate::core::MANAGER_CONFIG_FILE)
}
