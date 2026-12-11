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
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub mod file {
    pub use super::file_wire::{FileVersion, ListFileNamesResponse};
}

#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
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
