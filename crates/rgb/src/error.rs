use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    /// The link to the device is down; the fixture will reconnect with backoff.
    #[error("disconnected: {0}")]
    Disconnected(String),
    #[error("timed out: {0}")]
    Timeout(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    /// The device or this platform cannot do what was asked.
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
    #[error("authentication needed: {0}")]
    Auth(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

impl Error {
    /// Whether reconnecting and retrying can help.
    pub fn is_transient(&self) -> bool {
        matches!(self, Error::Disconnected(_) | Error::Timeout(_) | Error::Io(_))
    }
}

pub type Result<T> = core::result::Result<T, Error>;
