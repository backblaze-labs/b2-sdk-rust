//! The HTTP transport seam.
//!
//! This module defines the [`HttpTransport`] trait (the single test seam), the shared host-validation
//! helper ([`host`]), the `User-Agent` builder ([`user_agent`]) and the default `reqwest` backend.
//! The auth session and refresh gate build on this trait (see `src/auth/`, `src/client.rs`); the
//! retry policy belongs to `foundation/errors-retries`.

use bytes::Bytes;
use http::{Request, Response};
use std::future::Future;
use std::pin::Pin;

pub mod host;
pub mod user_agent;

pub use host::HostPolicy;

#[cfg(feature = "reqwest-backend")]
mod reqwest_backend;
#[cfg(feature = "reqwest-backend")]
pub use reqwest_backend::ReqwestTransport;

#[cfg(any(test, feature = "simulator"))]
mod simulator;

#[cfg(any(test, feature = "simulator"))]
pub use simulator::{ScriptedFailure, Simulator};

/// A boxed, sendable future; keeps [`HttpTransport`] usable as `Arc<dyn HttpTransport>`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A sendable response-body stream. Each item is a bounded transport chunk.
pub type ResponseBody =
    Pin<Box<dyn futures_util::Stream<Item = Result<Bytes, TransportError>> + Send + 'static>>;

/// A failure to complete an HTTP exchange at all (connect, TLS, timeout). An HTTP error status is
/// a normal [`Response`], not a `TransportError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportError {
    message: String,
}

impl TransportError {
    /// Creates an error carrying `message`.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "transport error: {}", self.message)
    }
}

impl std::error::Error for TransportError {}

/// The single test seam: sends one buffered request and returns the buffered response.
///
/// Implementations must be cheap to share across tasks; the request body is fully read before the
/// call so a backend never needs to hold shared state across an await.
pub trait HttpTransport: Send + Sync + std::fmt::Debug + 'static {
    /// Executes `request` and returns the response, whatever its status.
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>>;

    /// Opens a streaming response without collecting its body. Backends without streaming support
    /// fail explicitly rather than silently buffering an arbitrary-size response.
    fn execute_stream(
        &self,
        _request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
        Box::pin(async {
            Err(TransportError::new(
                "streaming response not supported by transport",
            ))
        })
    }
}
