//! Backblaze B2 Cloud Storage SDK for Rust.
//!
//! This crate provides the foundation: the core wire types, the `X-Bz-File-Name` / `X-Bz-Info-*`
//! codec, the [`transport`] seam, and the [`Client`] with its authorization session and coalesced
//! single-refresh 401 gate ([`auth`], [`client`]).

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(test)]
extern crate self as b2_sdk;

pub mod auth;
pub mod buckets;
pub mod client;
pub mod codec;
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub mod encryption;
pub mod error;
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub mod files;
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub mod keys;
#[cfg(feature = "unstable-data-plane")]
mod listing;
/// Inbound event notification verification and parsing (preview).
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub mod notifications;
#[cfg(feature = "unstable-data-plane")]
mod progress;
pub mod retry;
pub mod secret;
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub mod sync;
pub mod transport;
pub mod types;
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub mod urls;

pub use auth::FileSessionStore;
pub use client::{
    Client, ClientOptions, PersistenceOperation, PersistenceWarning, PersistenceWarnings,
};
pub use error::{Error, ErrorKind};
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub use files::upload::{
    UploadBody, UploadFile, UploadOptions, UploadResult, UploadStream, UploadVerification,
};
pub use secret::Secret;
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub use sync::{
    Comparator, SyncCancellation, SyncError, SyncFileFailure, SyncOptions, SyncResult, sync,
};
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub use urls::{AuthorizedUrl, DownloadToken, UrlClient};
