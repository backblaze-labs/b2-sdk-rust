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
#[cfg_attr(docsrs, doc(cfg(feature = "reqwest-backend")))]
#[cfg(feature = "reqwest-backend")]
pub use reqwest_backend::{ReqwestTransport, ReqwestTransportBuilder};

#[cfg(any(test, feature = "simulator"))]
mod simulator;

#[cfg_attr(docsrs, doc(cfg(feature = "simulator")))]
#[cfg(any(test, feature = "simulator"))]
pub use simulator::{ScriptedFailure, Simulator};

/// A boxed, sendable future; keeps [`HttpTransport`] usable as `Arc<dyn HttpTransport>`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A sendable upload-body stream. Read errors are preserved for the caller.
pub type RequestBody =
    Pin<Box<dyn futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static>>;

/// A sendable response-body stream. Each item is a bounded transport chunk.
pub type ResponseBody =
    Pin<Box<dyn futures_util::Stream<Item = Result<Bytes, TransportError>> + Send + 'static>>;

/// A failure to complete an HTTP exchange at all (connect, TLS, timeout). An HTTP error status is
/// a normal [`Response`], not a `TransportError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportError {
    message: String,
    outcome_unknown: bool,
    response_too_large: bool,
    upload_unsupported: bool,
    diagnostic_is_sanitized: bool,
}

impl TransportError {
    /// Creates an error for a failure known to have occurred before transmission.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            outcome_unknown: false,
            response_too_large: false,
            upload_unsupported: false,
            diagnostic_is_sanitized: false,
        }
    }
    /// Creates an error when a request may have reached the service.
    pub fn outcome_unknown(message: impl Into<String>) -> Self {
        Self {
            outcome_unknown: true,
            ..Self::new(message)
        }
    }
    // The built-in backend uses this after validating and redacting its own diagnostics.
    #[cfg(feature = "reqwest-backend")]
    fn with_sanitized_diagnostic(message: String, outcome_unknown: bool) -> Self {
        Self {
            outcome_unknown,
            diagnostic_is_sanitized: true,
            ..Self::new(message)
        }
    }
    #[cfg(feature = "reqwest-backend")]
    fn response_too_large() -> Self {
        Self {
            response_too_large: true,
            ..Self::with_sanitized_diagnostic("buffered response is too large".into(), false)
        }
    }
    pub(crate) fn is_response_too_large(&self) -> bool {
        self.response_too_large
    }
    pub(crate) fn sanitized_diagnostic(&self) -> Option<&str> {
        self.diagnostic_is_sanitized.then_some(&self.message)
    }
    fn unsupported_upload() -> Self {
        Self {
            message: "streaming upload not supported by transport".into(),
            outcome_unknown: false,
            response_too_large: false,
            upload_unsupported: true,
            diagnostic_is_sanitized: false,
        }
    }
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn is_upload_unsupported(&self) -> bool {
        self.upload_unsupported
    }
    pub(crate) fn is_outcome_unknown(&self) -> bool {
        self.outcome_unknown
    }
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "transport error: {}", self.message)
    }
}

impl std::error::Error for TransportError {}

/// The HTTP transport seam shared by control requests, streaming uploads, and downloads.
///
/// Implementations must be cheap to share across tasks. Control requests use buffered bodies;
/// upload and download methods transfer streams without collecting the entire payload.
pub trait HttpTransport: Send + Sync + std::fmt::Debug + 'static {
    /// Executes `request` and returns the response, whatever its status.
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>>;

    /// Sends a streaming request body without buffering it. Backends without upload streaming
    /// support fail explicitly rather than collecting an unbounded body.
    fn execute_upload(
        &self,
        _request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async { Err(TransportError::unsupported_upload()) })
    }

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

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
