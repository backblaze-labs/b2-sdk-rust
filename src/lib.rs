//! Backblaze B2 Cloud Storage SDK for Rust.
//!
//! This crate currently provides the foundation types: ID newtypes, the v4 wire types and the
//! `X-Bz-File-Name` / `X-Bz-Info-*` percent-encoding codec.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod codec;
pub mod transport;
pub mod types;

pub use types::CoreError;
