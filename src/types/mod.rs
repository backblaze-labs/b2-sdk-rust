//! ID newtypes, extensible enums and the v4 wire request/response types.
//!
//! Wire structs are `#[non_exhaustive]` and ignore unknown fields; enums carry an `Unknown(String)`
//! catch-all. Callers matching on either must keep a wildcard arm.

mod encryption;
mod enums;
mod ids;

pub mod auth;
pub mod bucket;
pub mod error_body;
// Keep the simulator's wire representation internal when Preview is disabled.
#[cfg(any(test, feature = "simulator", feature = "unstable-data-plane"))]
#[path = "file.rs"]
pub(crate) mod file_wire;

/// File responses for the Preview data-plane APIs.
#[cfg(feature = "unstable-data-plane")]
pub mod file {
    pub use super::file_wire::{FileVersion, ListFileNamesResponse};
}

#[cfg(feature = "unstable-data-plane")]
pub mod upload;

pub use encryption::{DefaultServerSideEncryption, Encryption};
pub use enums::{
    BucketType, Capability, EncryptionAlgorithm, FileAction, LegalHold, RetentionMode,
};
pub use ids::{
    AccountId, ApplicationKeyId, B2TimestampMillis, BucketId, BucketName, ContentSha1, FileId,
    Sha1Digest,
};

/// Error returned by the foundation types and codec.
///
/// This is a minimal stand-in; `foundation/errors-retries` folds these into the public `Error`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CoreError {
    /// A caller-supplied value is invalid (empty or over-length name, malformed escape).
    InvalidConfig(String),
    /// A value could not be parsed from or written to its wire form.
    Serialization(String),
}

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidConfig(m) => write!(f, "invalid config: {m}"),
            Self::Serialization(m) => write!(f, "serialization error: {m}"),
        }
    }
}

impl std::error::Error for CoreError {}
