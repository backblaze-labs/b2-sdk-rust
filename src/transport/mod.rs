//! The HTTP transport seam.
//!
//! This module currently defines only the [`HttpTransport`] trait. The `reqwest` backend, the auth
//! session, the refresh gate and retry policy belong to `foundation/transport-auth` and
//! `foundation/errors-retries` and build on this trait.

use bytes::Bytes;
use http::{Request, Response};
use std::future::Future;
use std::pin::Pin;

#[cfg(any(test, feature = "simulator"))]
mod simulator;

#[cfg(any(test, feature = "simulator"))]
pub use simulator::{ScriptedFailure, Simulator};

/// A boxed, sendable future; keeps [`HttpTransport`] usable as `Arc<dyn HttpTransport>`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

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
}
