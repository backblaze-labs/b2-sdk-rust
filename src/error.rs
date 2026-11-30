//! The foundation error type.
//!
//! This is the minimal error surface `foundation/transport-auth` needs. The full public `Error` /
//! `ErrorKind` with status/code/retry classification is `foundation/errors-retries`' job; it folds
//! these variants in (see `ARCHITECTURE.md`, `src/error.rs` row). Every variant's `Display` and
//! `Debug` is secret-free by construction: an application key or authorization token is never placed
//! into an error message (R5).

use std::fmt;

/// An error from client construction, authorization, host validation or transport.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// A caller-supplied option is invalid (for example a `User-Agent` suffix containing CR/LF).
    InvalidConfig(String),
    /// A URL adopted from configuration or an authorize response failed host validation (R6).
    InvalidUrlHost(String),
    /// The HTTP exchange could not be completed at all (connect, TLS, timeout).
    Transport(String),
    /// Authorization failed, or a non-upload request stayed `401` after a single re-authorize (R4).
    Auth(String),
    /// A response body could not be parsed into its expected shape.
    Serialization(String),
    /// A session store could not be read or written.
    Store(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(m) => write!(f, "invalid configuration: {m}"),
            Self::InvalidUrlHost(m) => write!(f, "invalid URL host: {m}"),
            Self::Transport(m) => write!(f, "transport error: {m}"),
            Self::Auth(m) => write!(f, "authorization error: {m}"),
            Self::Serialization(m) => write!(f, "serialization error: {m}"),
            Self::Store(m) => write!(f, "session store error: {m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<crate::types::CoreError> for Error {
    fn from(e: crate::types::CoreError) -> Self {
        match e {
            crate::types::CoreError::InvalidConfig(m) => Self::InvalidConfig(m),
            crate::types::CoreError::Serialization(m) => Self::Serialization(m),
        }
    }
}

impl From<crate::transport::TransportError> for Error {
    fn from(e: crate::transport::TransportError) -> Self {
        Self::Transport(e.to_string())
    }
}
