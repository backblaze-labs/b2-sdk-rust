//! Backblaze B2 Cloud Storage SDK for Rust.
//!
//! This crate provides the foundation: the core wire types, the `X-Bz-File-Name` / `X-Bz-Info-*`
//! codec, the [`transport`] seam, and the [`Client`] with its authorization session and coalesced
//! single-refresh 401 gate ([`auth`], [`client`]).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod auth;
pub mod buckets;
pub mod client;
pub mod codec;
pub mod error;
pub mod files;
pub mod keys;
mod listing;
pub mod retry;
pub mod secret;
pub mod transport;
pub mod types;
pub mod urls;

pub use client::{Client, ClientOptions};
pub use error::{Error, ErrorKind};
pub use secret::Secret;
pub use types::CoreError;
pub use urls::{AuthorizedUrl, DownloadToken, UrlClient};
