//! Errors returned by the public API.

use std::path::PathBuf;

/// Everything that can go wrong in the data layer. Messages are meant to be shown to the user
/// (Get Info errors, scan errors), so they say what failed in plain words.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{path}: {source}")]
    IoAt {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("tags: {0}")]
    Tags(String),
    #[error("ffmpeg: {0}")]
    Ffmpeg(String),
    #[error("image: {0}")]
    Image(String),
    #[error("file watching: {0}")]
    Watch(String),
    /// A request the data layer refuses (e.g. editing a smart playlist's items).
    #[error("{0}")]
    Invalid(String),
    #[error("not found: {0}")]
    NotFound(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub(crate) fn io_at(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Error::IoAt { path: path.into(), source }
    }

    pub(crate) fn invalid(msg: impl Into<String>) -> Self {
        Error::Invalid(msg.into())
    }
}

impl From<lofty::error::FileParseError> for Error {
    fn from(e: lofty::error::FileParseError) -> Self {
        Error::Tags(e.to_string())
    }
}

impl From<lofty::error::FileEncodingError> for Error {
    fn from(e: lofty::error::FileEncodingError) -> Self {
        Error::Tags(e.to_string())
    }
}

impl From<notify::Error> for Error {
    fn from(e: notify::Error) -> Self {
        Error::Watch(e.to_string())
    }
}

impl From<image::ImageError> for Error {
    fn from(e: image::ImageError) -> Self {
        Error::Image(e.to_string())
    }
}

/// Attaches the path to an `io::Error`.
pub(crate) trait IoContext<T> {
    fn at(self, path: impl Into<PathBuf>) -> Result<T>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn at(self, path: impl Into<PathBuf>) -> Result<T> {
        self.map_err(|e| Error::io_at(path, e))
    }
}
