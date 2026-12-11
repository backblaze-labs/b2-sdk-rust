//! The public error type and its classification (`foundation/errors-retries` R1–R4).
//!
//! [`Error`] is a single public error for the whole crate: a boxed inner (so `size_of::<Error>()`
//! stays at one pointer, R1), a `#[non_exhaustive]` [`ErrorKind`], the classification accessors
//! ([`Error::status`], [`Error::b2_code`], [`Error::request_id`], [`Error::retry_after`],
//! [`Error::is_retryable`], R2–R3), and a preserved [`std::error::Error::source`] chain that never
//! exposes `reqwest::Error` in the public API (R4).
//!
//! This folds in the minimal error the transport-auth foundation shipped: construction lives in
//! `pub(crate)` helpers used by `client`, `auth`, `transport` and the retry executor. Response
//! errors omit unstructured bodies and sanitize recognized credentials before storing diagnostics.

use crate::secret::{CredentialField, credential_field};
use crate::types::error_body::ErrorBody;
use bytes::Bytes;
use http::Response;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use std::error::Error as StdError;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::time::Duration;
use zeroize::Zeroizing;

/// A boxed, sendable underlying cause (I/O, TLS, serde) kept off the public API.
pub type BoxError = Box<dyn StdError + Send + Sync + 'static>;

/// The category of an [`Error`]. New variants may be added, so a `match` on it from another crate
/// must carry a wildcard arm (`#[non_exhaustive]`, R1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// B2 answered with an error status and (usually) a B2 error code — see [`Error::b2_code`].
    Api,
    /// The HTTP exchange could not be completed before the request was sent (DNS, connect, TLS,
    /// reset). Treated as a pre-transmission failure by the retry rules (R8).
    Transport,
    /// A request may have reached the service but its outcome is unknown. A non-idempotent call
    /// is not retried after this (R8).
    Timeout,
    /// Waiting for a shared authorization refresh exceeded its configured bound.
    RefreshStalled,
    /// A downloaded or uploaded body failed its SHA-1 check. Never retried (R3).
    ChecksumMismatch,
    /// A URL adopted from configuration or an authorize response failed host validation (R3).
    InvalidUrlHost,
    /// A caller-supplied option is invalid (for example a `User-Agent` suffix containing CR/LF).
    InvalidConfig,
    /// The configured session store returned an I/O or persistence failure.
    SessionStore,
    /// Existing bucket replication configuration could not be read safely.
    ReplicationUnreadable,
    /// Replication destination was updated, but updating the source failed.
    ReplicationPartial,
    /// Existing bucket Object Lock settings could not be read safely.
    ObjectLockUnreadable,
    /// A response body could not be parsed into its expected shape.
    Serialization,
    /// A caller-supplied stream could not be read. Never retried (R8).
    StreamIo,
    /// A non-replayable upload failed and its source cannot be retried.
    #[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
    #[cfg(any(test, feature = "unstable-data-plane"))]
    NonReplayableUpload,
    /// The requested operation is unsupported on this platform.
    Unsupported,
    /// A cooperative operation was cancelled.
    Cancelled,
    /// An operation completed with one or more individual failures.
    PartialFailure,
}

/// The heap-allocated body of an [`Error`]. Private: the public surface is the accessors.
#[derive(Clone, Debug)]
struct ErrorImpl {
    kind: ErrorKind,
    status: Option<u16>,
    code: Option<String>,
    message: String,
    request_id: Option<String>,
    retry_after_secs: Option<u64>,
    #[cfg(feature = "unstable-data-plane")]
    delete_lock_refusal: bool,
    #[cfg(feature = "unstable-data-plane")]
    orphaned_file_id: Option<crate::types::FileId>,
    refresh_failed: bool,
    source: Option<std::sync::Arc<dyn StdError + Send + Sync>>,
}

/// Sanitized diagnostics attached to an API response that is returned to a caller for classification.
#[derive(Clone)]
struct ApiDiagnostics {
    code: Option<String>,
    message: String,
    request_id: Option<String>,
}

/// The one error every B2 SDK operation returns.
///
/// The inner data is boxed so the type is a single pointer wide (R1). Use [`Error::kind`] and the
/// classification accessors rather than matching the internal shape.
/// Caller-provided causes are available through [`StdError::source`]. The SDK does not include
/// their text in its own Display or Debug output.
pub struct Error(Box<ErrorImpl>);

impl Error {
    /// Builds an error of `kind` carrying `message`, with everything else absent.
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self::from_safe_message(kind, sanitize_diagnostic(message.into()))
    }

    fn from_safe_message(kind: ErrorKind, message: String) -> Self {
        Error(Box::new(ErrorImpl {
            kind,
            status: None,
            code: None,
            message,
            request_id: None,
            retry_after_secs: None,
            #[cfg(feature = "unstable-data-plane")]
            delete_lock_refusal: false,
            #[cfg(feature = "unstable-data-plane")]
            orphaned_file_id: None,
            refresh_failed: false,
            source: None,
        }))
    }

    /// A caller-supplied option is invalid.
    pub(crate) fn invalid_config(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidConfig, message)
    }

    /// A URL failed host validation.
    pub(crate) fn invalid_url_host(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidUrlHost, message)
    }

    /// A pre-transmission HTTP failure (connect, DNS, TLS, reset).
    #[cfg(any(test, feature = "unstable-data-plane"))]
    pub(crate) fn transport(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Transport, message)
    }

    // The three constructors below name `ErrorKind`s no foundation code path produces yet (a read
    // timeout, a download checksum failure, a caller-stream read error); the download and upload
    // feature waves emit them. They are exercised now by the retry executor's timeout handling and
    // the R4 secret canary over every kind.

    /// A request timed out after being sent (outcome unknown).
    #[allow(dead_code)]
    pub(crate) fn timeout(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Timeout, message)
    }

    /// A body failed its SHA-1 check.
    #[allow(dead_code)]
    pub(crate) fn checksum_mismatch(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::ChecksumMismatch, message)
    }

    /// A response body could not be parsed.
    pub(crate) fn serialization(message: impl Into<String>) -> Self {
        let message = Zeroizing::new(message.into());
        // Serde can quote an upstream value in a type or value error. Keep the
        // parsing context and omit the diagnostic suffix containing that value.
        let message = ["invalid type: string ", "invalid value: string "]
            .into_iter()
            .filter_map(|marker| message.find(marker).map(|start| start + marker.len()))
            .min()
            .map_or_else(
                || message.to_string(),
                |end| format!("{}[REDACTED]", &message[..end]),
            );
        Self::new(ErrorKind::Serialization, message)
    }

    /// A caller-supplied stream could not be read.
    #[allow(dead_code)]
    pub(crate) fn stream_io(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::StreamIo, message)
    }

    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn non_replayable_upload(source: Error) -> Self {
        let mut error = Self::new(
            ErrorKind::NonReplayableUpload,
            "non-replayable upload failed; source cannot be retried",
        );
        error.0.status = source.0.status;
        error.0.code = source.0.code.clone();
        error.0.request_id = source.0.request_id.clone();
        error.0.retry_after_secs = source.0.retry_after_secs;
        if let Some(id) = &source.0.orphaned_file_id {
            error = error.with_orphaned_upload(id);
        }
        error.with_source(Box::new(source))
    }

    pub(crate) fn shared_refresh_failure(&self) -> Self {
        let mut inner = self.0.clone();
        inner.refresh_failed = true;
        Self(inner)
    }

    pub(crate) fn refresh_failed(&self) -> bool {
        self.0.refresh_failed
    }

    /// An API-level error at `status` with `message`, no parsed body code.
    pub(crate) fn api_status(status: u16, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Api, message).with_status(status)
    }

    /// Sets the HTTP status.
    pub(crate) fn with_status(mut self, status: u16) -> Self {
        self.0.status = Some(status);
        self
    }

    /// Sets the B2 error code.
    pub(crate) fn with_code(mut self, code: impl Into<String>) -> Self {
        self.0.code = Some(code.into());
        self
    }

    /// Attaches the underlying cause for the [`source`](StdError::source) chain (R4).
    pub(crate) fn with_source(mut self, source: BoxError) -> Self {
        self.0.source = Some(source.into());
        self
    }

    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn with_orphaned_upload(self, id: &crate::types::FileId) -> Self {
        self.with_failed_upload_cleanup(id, None)
    }

    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn with_failed_upload_cleanup(
        mut self,
        id: &crate::types::FileId,
        cleanup: Option<&Self>,
    ) -> Self {
        if let Some(cleanup) = cleanup {
            self.0
                .message
                .push_str(&format!("; multipart cleanup failed: {cleanup}"));
        } else {
            self.0
                .message
                .push_str("; multipart cleanup failed or timed out");
        }
        self.with_unfinished_upload(id)
    }

    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn with_unfinished_upload(mut self, id: &crate::types::FileId) -> Self {
        self.0.orphaned_file_id = Some(id.clone());
        let diagnostic_id = sanitize_diagnostic(id.as_str().to_owned());
        self.0
            .message
            .push_str(&format!("; unfinished file ID: {diagnostic_id}"));
        self
    }

    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn with_committed_file(mut self, id: &crate::types::FileId) -> Self {
        self.0.orphaned_file_id = Some(id.clone());
        let diagnostic_id = sanitize_diagnostic(id.as_str().to_owned());
        self.0
            .message
            .push_str(&format!("; committed file ID: {diagnostic_id}"));
        self
    }

    /// Builds an API error from the HTTP status, sanitized B2 JSON diagnostics, and retry metadata.
    /// The raw response body is never stored.
    pub(crate) fn from_api_response(response: &Response<Bytes>) -> Self {
        let status = response.status().as_u16();
        let ApiDiagnostics {
            code,
            message,
            request_id,
        } = response
            .extensions()
            .get::<ApiDiagnostics>()
            .cloned()
            .unwrap_or_else(|| Self::api_diagnostics(response, None, &[]));
        let retry_after_secs = header_str(response, "retry-after").and_then(parse_retry_after_secs);
        Error(Box::new(ErrorImpl {
            kind: ErrorKind::Api,
            status: Some(status),
            code,
            message,
            request_id,
            retry_after_secs,
            #[cfg(feature = "unstable-data-plane")]
            delete_lock_refusal: false,
            #[cfg(feature = "unstable-data-plane")]
            orphaned_file_id: None,
            refresh_failed: false,
            source: None,
        }))
    }

    /// Keep sanitized diagnostics with the response without retaining the sent credentials.
    pub(crate) fn record_api_diagnostics(
        response: &mut Response<Bytes>,
        request_headers: &http::HeaderMap,
        request_body: &[u8],
    ) {
        let diagnostics =
            Self::api_diagnostics(response, Some((request_headers, request_body)), &[]);
        response.extensions_mut().insert(diagnostics);
    }

    pub(crate) fn from_authorize_response(
        response: &mut Response<Bytes>,
        headers: &http::HeaderMap,
        app_key: &str,
    ) -> Self {
        let diagnostics = Self::api_diagnostics(response, Some((headers, &[])), &[app_key]);
        response.extensions_mut().insert(diagnostics);
        Self::from_api_response(response).without_response_message()
    }

    fn api_diagnostics(
        response: &Response<Bytes>,
        request: Option<(&http::HeaderMap, &[u8])>,
        secrets: &[&str],
    ) -> ApiDiagnostics {
        let status = response.status().as_u16();
        let body = serde_json::from_slice::<Value>(response.body()).ok();
        let mut credentials = HashSet::new();
        for secret in secrets {
            add_credential(secret, &mut credentials);
        }
        if let Some(body) = &body {
            collect_credentials(body, false, &mut credentials);
        }
        if let Some((_, request_body)) = request
            && let Ok(body) = serde_json::from_slice::<Value>(request_body)
        {
            collect_credentials(&body, false, &mut credentials);
        }
        let request_headers = request.into_iter().flat_map(|(headers, _)| headers);
        for (name, value) in response.headers().iter().chain(request_headers) {
            if (value.is_sensitive() || credential_field(name.as_str()).is_some())
                && let Ok(value) = std::str::from_utf8(value.as_bytes())
            {
                add_credential(value, &mut credentials);
                if let Some((scheme, value)) = value.split_once(' ')
                    && (scheme.eq_ignore_ascii_case("bearer")
                        || scheme.eq_ignore_ascii_case("basic"))
                {
                    add_credential(value, &mut credentials);
                }
            }
        }
        let credentials: Vec<_> = credentials
            .into_iter()
            .map(|value: Credential| value.0)
            .collect();
        let sanitize = |text: &str| sanitize_response_text(text, &credentials);
        let parsed = body
            .as_ref()
            .and_then(|body| ErrorBody::deserialize(body).ok());
        let code = parsed
            .as_ref()
            .and_then(|body| body.code.as_deref())
            .and_then(sanitize);
        let message = parsed
            .and_then(|body| body.message)
            .map(|message| redact_response_message(&message, &credentials))
            .or_else(|| code.clone())
            .unwrap_or_else(|| format!("B2 returned HTTP {status}"));
        let request_id = header_str(response, "x-bz-request-id").and_then(sanitize);
        ApiDiagnostics {
            code,
            message,
            request_id,
        }
    }

    /// Remove server-provided message text from a credential-issuing API error.
    pub(crate) fn without_response_message(mut self) -> Self {
        if self.0.kind == ErrorKind::Api {
            self.0.message = self.0.status.map_or_else(
                || "B2 authorization failed".to_owned(),
                |status| format!("B2 returned HTTP {status}"),
            );
        }
        self
    }

    /// Preserve only the known upload-token conflict message required by retry classification.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn from_upload_response(
        response: &Response<Bytes>,
        secrets: &[&str],
        headers: Option<&http::HeaderMap>,
        is_data_request: bool,
    ) -> Self {
        let mut error = Self::from_api_response(response);
        let conflict = is_data_request
            && error.status() == Some(400)
            && error
                .message()
                .starts_with("more than one upload using auth token");
        let message = error.message().to_ascii_lowercase();
        // An observed B2 upload response uses "Sha1 did not match data received":
        // https://github.com/rclone/rclone/issues/400
        let checksum = is_data_request
            && error.status() == Some(400)
            && error.b2_code() == Some("bad_request")
            && (message.contains("sha1") || message.contains("sha-1"))
            && (message.contains("did not match") || message.contains("mismatch"));
        error = error.without_response_message();
        if conflict {
            error.0.message = "more than one upload using auth token".to_owned();
        } else if checksum {
            error.0.kind = ErrorKind::ChecksumMismatch;
            error.0.message = "upload SHA-1 mismatch".to_owned();
        }
        error.redact_upload_fields(secrets, headers)
    }

    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn sanitize_upload_operation(
        mut self,
        secrets: &[&str],
        headers: Option<&http::HeaderMap>,
    ) -> Self {
        self.0.message = self.0.status.map_or_else(
            || "upload request failed".to_owned(),
            |status| format!("B2 returned HTTP {status}"),
        );
        self.redact_upload_fields(secrets, headers)
    }

    #[cfg(feature = "unstable-data-plane")]
    fn redact_upload_fields(mut self, secrets: &[&str], headers: Option<&http::HeaderMap>) -> Self {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use zeroize::Zeroizing;
        let mut patterns: Vec<Zeroizing<String>> = secrets
            .iter()
            .filter(|s| !s.is_empty())
            .flat_map(|s| {
                [
                    Zeroizing::new((*s).to_owned()),
                    Zeroizing::new(crate::codec::encode_info(s)),
                ]
            })
            .collect();
        if let Some(headers) = headers {
            for name in [
                "x-bz-server-side-encryption-customer-key",
                "x-bz-server-side-encryption-customer-key-md5",
            ] {
                if let Some(value) = headers.get(name).and_then(|value| value.to_str().ok()) {
                    patterns.push(Zeroizing::new(value.to_owned()));
                    patterns.push(Zeroizing::new(crate::codec::encode_info(value)));
                    if let Ok(bytes) = STANDARD.decode(value) {
                        let bytes = Zeroizing::new(bytes);
                        patterns.push(Zeroizing::new(
                            bytes.iter().map(|b| format!("{b:02x}")).collect(),
                        ));
                        patterns.push(Zeroizing::new(
                            bytes.iter().map(|b| format!("{b:02X}")).collect(),
                        ));
                        if let Ok(text) = std::str::from_utf8(&bytes) {
                            patterns.push(Zeroizing::new(text.to_owned()));
                        }
                    }
                }
            }
        }
        let unsafe_field = |field: &str| {
            patterns
                .iter()
                .any(|pattern| !pattern.is_empty() && field.contains(pattern.as_str()))
        };
        if self.0.code.as_deref().is_some_and(unsafe_field) {
            self.0.code = None;
        }
        if self.0.request_id.as_deref().is_some_and(unsafe_field) {
            self.0.request_id = None;
        }
        self
    }

    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn without_sensitive_details(mut self) -> Self {
        self.0.message = "notification request failed".to_owned();
        self.0.code = None;
        self.0.request_id = None;
        self
    }

    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn redact_sse_response(self, headers: &http::HeaderMap) -> Self {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use zeroize::Zeroizing;
        let mut error = self.without_response_message();
        let mut patterns: Vec<Zeroizing<String>> = Vec::new();
        for name in [
            "x-bz-server-side-encryption-customer-key",
            "x-bz-server-side-encryption-customer-key-md5",
        ] {
            for value in headers.get_all(name) {
                if let Ok(value) = value.to_str() {
                    patterns.push(Zeroizing::new(value.to_owned()));
                    patterns.push(Zeroizing::new(crate::codec::encode_info(value)));
                    if let Ok(decoded) = STANDARD.decode(value) {
                        let decoded = Zeroizing::new(decoded);
                        patterns.push(Zeroizing::new(
                            decoded.iter().map(|b| format!("{b:02x}")).collect(),
                        ));
                        patterns.push(Zeroizing::new(
                            decoded.iter().map(|b| format!("{b:02X}")).collect(),
                        ));
                        if let Ok(text) = std::str::from_utf8(&decoded) {
                            patterns.push(Zeroizing::new(text.to_owned()));
                        }
                    }
                }
            }
        }
        let contains_secret = |value: &str| {
            patterns
                .iter()
                .any(|p| !p.is_empty() && value.contains(p.as_str()))
        };
        if contains_secret(&error.0.message) {
            error.0.message = "copy operation failed".to_owned();
        }
        if error.0.code.as_deref().is_some_and(contains_secret) {
            error.0.code = None;
        }
        if error.0.request_id.as_deref().is_some_and(contains_secret) {
            error.0.request_id = None;
        }
        error
    }

    /// Omit untrusted upload transport details, which can include URLs or bearer tokens.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn without_upload_transport_details(mut self) -> Self {
        self.0.message = "upload transport failed".to_owned();
        self.0.code = None;
        self.0.request_id = None;
        self
    }

    /// Classify a download failure without exposing its body, URL, ID, or SSE-C values.
    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn from_download_response(
        response: &Response<Bytes>,
        path: &str,
        headers: Option<&http::HeaderMap>,
        missing_key: bool,
    ) -> Self {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use zeroize::Zeroizing;
        let mut error = Self::from_api_response(response);
        let status = response.status().as_u16();
        let json_error = serde_json::from_slice::<ErrorBody>(response.body()).is_ok();
        let original_message = Zeroizing::new(std::mem::take(&mut error.0.message));
        let mut patterns: Vec<Zeroizing<String>> = vec![Zeroizing::new(path.to_owned())];
        if let Some((_, value)) = path.split_once("?fileId=") {
            patterns.push(Zeroizing::new(value.to_owned()));
            if let Ok(decoded) = crate::codec::decode_info(value) {
                patterns.push(Zeroizing::new(decoded));
            }
        }
        if let Some(headers) = headers {
            for name in [
                "x-bz-server-side-encryption-customer-key",
                "x-bz-server-side-encryption-customer-key-md5",
            ] {
                if let Some(value) = headers.get(name).and_then(|v| v.to_str().ok()) {
                    patterns.push(Zeroizing::new(value.to_owned()));
                    patterns.push(Zeroizing::new(crate::codec::encode_info(value)));
                    if let Ok(decoded) = STANDARD.decode(value) {
                        let decoded = Zeroizing::new(decoded);
                        patterns.push(Zeroizing::new(
                            decoded.iter().map(|b| format!("{b:02x}")).collect(),
                        ));
                        patterns.push(Zeroizing::new(
                            decoded.iter().map(|b| format!("{b:02X}")).collect(),
                        ));
                        if let Ok(text) = std::str::from_utf8(&decoded) {
                            patterns.push(Zeroizing::new(text.to_owned()));
                        }
                    }
                }
            }
        }
        patterns.sort_by_key(|value| std::cmp::Reverse(value.len()));
        if json_error {
            let mut remaining = original_message.as_str();
            let mut clean = String::with_capacity(remaining.len());
            while !remaining.is_empty() {
                if let Some(secret) = patterns
                    .iter()
                    .find(|p| !p.is_empty() && remaining.starts_with(p.as_str()))
                {
                    clean.push_str("[REDACTED]");
                    remaining = &remaining[secret.len()..];
                } else {
                    let ch = remaining.chars().next().expect("nonempty string");
                    clean.push(ch);
                    remaining = &remaining[ch.len_utf8()..];
                }
            }
            error.0.message = clean;
        } else {
            error.0.message = format!("B2 returned HTTP {status}");
        }
        let contains_secret = |value: &str| {
            patterns
                .iter()
                .any(|p| !p.is_empty() && value.contains(p.as_str()))
        };
        if error.0.code.as_deref().is_some_and(contains_secret) {
            error.0.code = None;
        }
        if error.0.request_id.as_deref().is_some_and(contains_secret) {
            error.0.request_id = None;
        }
        if missing_key
            && (status == 400 || (status == 403 && error.b2_code() == Some("access_denied")))
        {
            error
                .0
                .message
                .push_str(" (if this version is SSE-C encrypted, supply the key)");
        }
        error
    }

    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn with_copy_size_hint(mut self) -> Self {
        self.0
            .message
            .push_str("; use large-compose-mixed or select a smaller range");
        self
    }

    /// The error category (R1).
    pub fn kind(&self) -> ErrorKind {
        self.0.kind
    }

    /// The HTTP status, when the error came from a response (R2).
    pub fn status(&self) -> Option<u16> {
        self.0.status
    }

    /// The machine-readable B2 error code, when present (R2). A missing field is `None`, never a
    /// default.
    pub fn b2_code(&self) -> Option<&str> {
        self.0.code.as_deref()
    }

    /// The `X-Bz-Request-Id` header, when present (R2).
    pub fn request_id(&self) -> Option<&str> {
        self.0.request_id.as_deref()
    }

    /// The ID of an upload that may still be unfinished, or a committed compose file
    /// with contradictory finish metadata, when known.
    ///
    /// Check the file's status, then cancel an unfinished upload or delete a committed
    /// file version as needed. Do not cancel a committed file after a compose finish
    /// checksum mismatch.
    #[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
    #[cfg(feature = "unstable-data-plane")]
    pub fn orphaned_file_id(&self) -> Option<&crate::types::FileId> {
        self.0.orphaned_file_id.as_ref()
    }

    /// The server-requested retry delay from `Retry-After`, parsed as integer seconds; a
    /// non-integer (for example an HTTP-date) or a value `<= 0` is absent (R2, R6).
    pub fn retry_after(&self) -> Option<Duration> {
        self.0.retry_after_secs.map(Duration::from_secs)
    }

    /// Whether this error is transient and may be retried by an idempotent operation: `408`, `429`,
    /// `500`, `502`, `503`, `504`, or a transport/timeout failure. `400`, `403`, `cap_exceeded`,
    /// `unauthorized`, a checksum mismatch and an invalid URL host are permanent. A `401` is not
    /// retried here — it is handed to transport-auth's refresh gate (R3).
    pub fn is_retryable(&self) -> bool {
        match self.0.kind {
            ErrorKind::Transport | ErrorKind::Timeout => true,
            ErrorKind::Api => matches!(self.0.status, Some(408 | 429 | 500 | 502 | 503 | 504)),
            #[cfg(any(test, feature = "unstable-data-plane"))]
            ErrorKind::NonReplayableUpload => false,
            ErrorKind::ChecksumMismatch
            | ErrorKind::InvalidUrlHost
            | ErrorKind::InvalidConfig
            | ErrorKind::SessionStore
            | ErrorKind::ReplicationUnreadable
            | ErrorKind::ReplicationPartial
            | ErrorKind::ObjectLockUnreadable
            | ErrorKind::Serialization
            | ErrorKind::StreamIo
            | ErrorKind::Unsupported
            | ErrorKind::Cancelled
            | ErrorKind::PartialFailure
            | ErrorKind::RefreshStalled => false,
        }
    }

    /// Whether the service answered `409 conflict` (a stale `ifRevisionIs`). Never retried. A
    /// `409 duplicate_bucket_name` is a different failure and is not a conflict here.
    pub fn is_conflict(&self) -> bool {
        self.0.kind == ErrorKind::Api
            && self.0.status == Some(409)
            && self.0.code.as_deref() == Some("conflict")
    }

    /// Whether the service reported a missing resource. True for HTTP 404, for HTTP 400
    /// `file_not_present`, and for HTTP 400 `bad_request` whose message begins
    /// `application key does not exist:` (B2's response for an unknown application key).
    pub fn is_not_found(&self) -> bool {
        self.0.kind == ErrorKind::Api
            && (self.0.status == Some(404)
                || (self.0.status == Some(400)
                    && (self.0.code.as_deref() == Some("file_not_present")
                        || (self.0.code.as_deref() == Some("bad_request")
                            && self
                                .0
                                .message
                                .starts_with("application key does not exist:")))))
    }

    /// Whether deletion returned HTTP 401 `access_denied`. This can mean retention or a missing
    /// capability; the service's status, code, and message remain available for diagnosis.
    #[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
    #[cfg(feature = "unstable-data-plane")]
    pub fn is_lock_refusal(&self) -> bool {
        self.0.delete_lock_refusal
    }

    #[cfg(feature = "unstable-data-plane")]
    pub(crate) fn mark_delete_refusal(mut self) -> Self {
        self.0.delete_lock_refusal = self.0.kind == ErrorKind::Api
            && self.0.status == Some(401)
            && self.0.code.as_deref() == Some("access_denied");
        self
    }

    /// The human-readable message (secret-free by construction).
    #[cfg(any(test, feature = "unstable-data-plane"))]
    pub(crate) fn message(&self) -> &str {
        &self.0.message
    }
}

struct Credential(Zeroizing<String>);

impl PartialEq for Credential {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_str() == other.0.as_str()
    }
}
impl Eq for Credential {}
impl Hash for Credential {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_str().hash(state);
    }
}

fn add_credential(secret: &str, credentials: &mut HashSet<Credential>) {
    let secret = secret.trim();
    if !secret.is_empty() {
        for value in [
            secret.chars().filter(|&ch| ch >= '\u{20}').collect(),
            crate::codec::encode_info(secret),
        ] {
            if !value.is_empty() {
                credentials.insert(Credential(Zeroizing::new(value)));
            }
        }
    }
}

fn collect_credentials(value: &Value, sensitive: bool, credentials: &mut HashSet<Credential>) {
    match value {
        Value::Object(fields) => {
            for (name, value) in fields {
                collect_credentials(
                    value,
                    sensitive || credential_field(name).is_some(),
                    credentials,
                );
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_credentials(item, sensitive, credentials);
            }
        }
        Value::String(secret) if sensitive => add_credential(secret, credentials),
        _ => {}
    }
}

fn credential_separators(text: &str) -> impl Iterator<Item = (usize, CredentialField)> + '_ {
    text.match_indices([':', '=']).filter_map(|(index, _)| {
        // A message can quote nested JSON, leaving a backslash before its closing label quote.
        let prefix = text[..index].trim_end_matches(|ch: char| {
            ch.is_ascii_whitespace() || matches!(ch, '"' | '\'' | '\\')
        });
        let name = prefix
            .rsplit(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_')))
            .next()
            .unwrap_or_default();
        // Host validation already redacts signed URL parameters. Keep the rest of
        // that diagnostic only if the marker is the whole parameter value.
        let already_redacted = text[index + 1..]
            .strip_prefix("[REDACTED]")
            .is_some_and(|tail| tail.is_empty() || tail.starts_with(['&', '#']));
        if already_redacted {
            return None;
        }
        credential_field(name).map(|field| (index, field))
    })
}

fn sanitize_response_text(text: &str, credentials: &[Zeroizing<String>]) -> Option<String> {
    let text = Zeroizing::new(
        text.chars()
            .filter(|&ch| ch >= '\u{20}')
            .collect::<String>(),
    );
    if credential_separators(&text).next().is_some()
        || credentials
            .iter()
            .any(|secret| !secret.is_empty() && text.contains(secret.as_str()))
    {
        return None;
    }
    Some(text.to_string())
}

fn trailing_backslashes(value: &str) -> usize {
    value
        .bytes()
        .rev()
        .take_while(|&byte| byte == b'\\')
        .count()
}

fn quoted_value_end(value: &str, escapes: usize, quote: u8) -> Option<usize> {
    let start = escapes + 1;
    value[start..]
        .match_indices(char::from(quote))
        .find_map(|(index, _)| {
            let index = start + index;
            let slashes = trailing_backslashes(&value[..index]);
            // Each JSON escaping layer doubles the backslashes. Extra pairs of
            // literal backslashes can precede a closing, but not an inner quote.
            (slashes >= escapes && (slashes - escapes).is_multiple_of(2 * start))
                .then(|| index - escapes)
        })
}

/// Find the boundary of a JSON container whose quote delimiters were escaped in the message.
fn escaped_container_end(value: &str) -> Option<usize> {
    let escapes = trailing_backslashes(&value[..value.find('"')?]);
    if escapes == 0 {
        return None;
    }
    let mut closing = Vec::new();
    let mut offset = 0;
    while let Some(index) = value[offset..].find(['[', '{', ']', '}', '"']) {
        let index = offset + index;
        match value.as_bytes()[index] {
            b'[' => closing.push(b']'),
            b'{' => closing.push(b'}'),
            delimiter @ (b']' | b'}') if closing.pop()? == delimiter => {
                if closing.is_empty() {
                    return Some(index + 1);
                }
            }
            b'"' if trailing_backslashes(&value[offset..index]) == escapes => {
                let open = index - escapes;
                let end = quoted_value_end(&value[open..], escapes, b'"')?;
                offset = open + end + escapes + 1;
                continue;
            }
            _ => return None,
        }
        offset = index + 1;
    }
    None
}

fn is_container(value: &str) -> bool {
    value.starts_with(['{', '[']) && !value.starts_with("[REDACTED]")
}

/// Locate the value, leaving its surrounding quotes (including escaped quotes) intact.
fn credential_value(value: &str, field: CredentialField) -> std::ops::Range<usize> {
    let escapes = value.bytes().take_while(|&byte| byte == b'\\').count();
    if let Some(&quote @ (b'"' | b'\'')) = value.as_bytes().get(escapes) {
        return escapes + 1..quoted_value_end(value, escapes, quote).unwrap_or(value.len());
    }
    if is_container(value) {
        let mut json =
            serde_json::Deserializer::from_str(value).into_iter::<serde::de::IgnoredAny>();
        let end = if matches!(json.next(), Some(Ok(_))) {
            json.byte_offset()
        } else {
            escaped_container_end(value).unwrap_or(value.len())
        };
        return 0..end;
    }
    let separator = |ch: char| ch.is_whitespace() || matches!(ch, '&' | '#' | ',' | ';' | '}');
    let first_end = value.find(separator).unwrap_or(value.len());
    let rest = value[first_end..].trim_start();
    let after_scheme = if !rest.is_empty() && !rest.starts_with(separator) {
        if ["basic", "bearer", "token"]
            .iter()
            .any(|scheme| value[..first_end].eq_ignore_ascii_case(scheme))
        {
            value.len() - rest.len()
        } else if matches!(field, CredentialField::Authorization) {
            // Other schemes can supply a list of parameters, so the first word
            // is not a safe boundary for an unquoted authorization value.
            return 0..value.len();
        } else {
            0
        }
    } else {
        0
    };
    let end = value[after_scheme..]
        .find(separator)
        .map_or(value.len(), |end| after_scheme + end);
    0..end
}

struct RedactionBits {
    words: Vec<u64>,
}

impl RedactionBits {
    fn new(len: usize) -> Self {
        Self {
            words: vec![0; len.div_ceil(64)],
        }
    }

    fn get(&self, index: usize) -> bool {
        self.words[index / 64] & (1_u64 << (index % 64)) != 0
    }

    fn set_range(&mut self, range: std::ops::Range<usize>) {
        for index in range {
            self.words[index / 64] |= 1_u64 << (index % 64);
        }
    }
}

fn redact_response_message(text: &str, credentials: &[Zeroizing<String>]) -> String {
    let text = Zeroizing::new(
        text.chars()
            .filter(|&ch| ch >= '\u{20}')
            .collect::<String>(),
    );
    let mut ranges = Vec::new();
    let mut end = 0;
    for (separator, field) in credential_separators(&text) {
        if separator < end {
            continue;
        }
        let value = text[separator + 1..].trim_start();
        let offset = text.len() - value.len();
        // A bare composite header has no reliable terminator in a one-line diagnostic.
        // A quoted label, as in JSON, lets the value parser use structural boundaries.
        let range = if matches!(field, CredentialField::Composite)
            && !is_container(value)
            && !text[..separator].trim_end().ends_with(['"', '\''])
        {
            0..value.len()
        } else {
            credential_value(value, field)
        };
        end = offset + range.end;
        ranges.push(offset + range.start..end);
    }
    // Mark covered bytes and interior boundaries. Adjacent matches stay separate,
    // while an overlapping match marks their shared boundary as interior.
    let mut covered = RedactionBits::new(text.len());
    let mut interior = RedactionBits::new(text.len());
    let mut empty = RedactionBits::new(text.len() + 1);
    for range in ranges.into_iter().chain(
        credentials
            .iter()
            .filter(|secret| !secret.is_empty())
            .flat_map(|secret| {
                text.match_indices(secret.as_str())
                    .map(|(start, matched)| start..start + matched.len())
            }),
    ) {
        if range.start < range.end {
            covered.set_range(range.clone());
            interior.set_range(range.start + 1..range.end);
        } else {
            empty.set_range(range.start..range.start + 1);
        }
    }
    let mut output = String::new();
    let mut start = 0;
    let mut index = 0;
    while index < text.len() {
        if empty.get(index) && !interior.get(index) {
            output.push_str(&text[start..index]);
            output.push_str("[REDACTED]");
            start = index;
        }
        if covered.get(index) {
            output.push_str(&text[start..index]);
            output.push_str("[REDACTED]");
            index += 1;
            while index < text.len() && covered.get(index) && interior.get(index) {
                index += 1;
            }
            start = index;
        } else {
            index += 1;
        }
    }
    output.push_str(&text[start..]);
    if empty.get(text.len()) {
        output.push_str("[REDACTED]");
    }
    output
}

/// Sanitize diagnostic text without response fields to supply known credential values.
fn sanitize_diagnostic(message: String) -> String {
    let message = Zeroizing::new(message);
    sanitize_response_text(&message, &[]).unwrap_or_else(|| "[REDACTED]".to_owned())
}

/// Reads a header as UTF-8, if present and valid.
fn header_str<'a>(response: &'a Response<Bytes>, name: &str) -> Option<&'a str> {
    response.headers().get(name).and_then(|v| v.to_str().ok())
}

/// Parses `Retry-After` as positive integer seconds; anything else (HTTP-date, `<= 0`) is `None`
/// (blazer `parseRetryAfterSeconds`).
fn parse_retry_after_secs(raw: &str) -> Option<u64> {
    let n: i64 = raw.trim().parse().ok()?;
    (n > 0).then_some(n as u64)
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.kind {
            ErrorKind::Api => {
                write!(f, "B2 API error")?;
                if let Some(status) = self.0.status {
                    write!(f, " (HTTP {status}")?;
                    if let Some(code) = &self.0.code {
                        write!(f, " {code}")?;
                    }
                    write!(f, ")")?;
                }
                write!(f, ": {}", self.0.message)
            }
            ErrorKind::Transport => write!(f, "transport error: {}", self.0.message),
            ErrorKind::Timeout => write!(f, "request timed out: {}", self.0.message),
            ErrorKind::RefreshStalled => {
                write!(f, "authorization refresh stalled: {}", self.0.message)
            }
            ErrorKind::ChecksumMismatch => write!(f, "checksum mismatch: {}", self.0.message),
            ErrorKind::InvalidUrlHost => write!(f, "invalid URL host: {}", self.0.message),
            ErrorKind::InvalidConfig => write!(f, "invalid configuration: {}", self.0.message),
            ErrorKind::ReplicationUnreadable => write!(
                f,
                "replication configuration unreadable: {}",
                self.0.message
            ),
            ErrorKind::ReplicationPartial => {
                write!(f, "partial replication setup: {}", self.0.message)
            }
            ErrorKind::ObjectLockUnreadable => {
                write!(f, "Object Lock settings unreadable: {}", self.0.message)
            }
            ErrorKind::SessionStore => write!(f, "session store error: {}", self.0.message),
            ErrorKind::Serialization => write!(f, "serialization error: {}", self.0.message),
            ErrorKind::StreamIo => write!(f, "stream I/O error: {}", self.0.message),
            #[cfg(any(test, feature = "unstable-data-plane"))]
            ErrorKind::NonReplayableUpload => {
                write!(f, "non-replayable upload error: {}", self.0.message)
            }
            ErrorKind::Unsupported => write!(f, "unsupported operation: {}", self.0.message),
            ErrorKind::Cancelled => write!(f, "cancelled: {}", self.0.message),
            ErrorKind::PartialFailure => write!(f, "partial failure: {}", self.0.message),
        }
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Field-by-field, so the output is stable and still secret-free (every field is).
        f.debug_struct("Error")
            .field("kind", &self.0.kind)
            .field("status", &self.0.status)
            .field("code", &self.0.code)
            .field("message", &self.0.message)
            .field("request_id", &self.0.request_id)
            .field("retry_after_secs", &self.0.retry_after_secs)
            .field("has_source", &self.0.source.is_some())
            .finish()
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.0
            .source
            .as_deref()
            .map(|s| s as &(dyn StdError + 'static))
    }
}

/// Preserves the store error as the source without printing its private diagnostics.
impl From<crate::auth::SessionStoreError> for Error {
    fn from(error: crate::auth::SessionStoreError) -> Self {
        Self::new(ErrorKind::SessionStore, "session persistence failed")
            .with_source(Box::new(error))
    }
}

/// Classifies an empty key as configuration and rejected webhook input as serialization.
#[cfg(feature = "unstable-data-plane")]
impl From<crate::notifications::WebhookError> for Error {
    fn from(error: crate::notifications::WebhookError) -> Self {
        let kind = match error {
            crate::notifications::WebhookError::EmptySecret => ErrorKind::InvalidConfig,
            _ => ErrorKind::Serialization,
        };
        Self::new(kind, error.to_string()).with_source(Box::new(error))
    }
}

impl From<crate::transport::TransportError> for Error {
    fn from(e: crate::transport::TransportError) -> Self {
        let (kind, fallback) = if e.is_response_too_large() {
            // A response outside the buffering limit is permanent, even after an upload.
            (
                ErrorKind::Serialization,
                "HTTP response exceeded the buffering limit",
            )
        } else if e.is_outcome_unknown() {
            (ErrorKind::Timeout, "HTTP request outcome is unknown")
        } else {
            (ErrorKind::Transport, "HTTP transport failed")
        };
        if let Some(diagnostic) = e.sanitized_diagnostic() {
            Self::from_safe_message(kind, diagnostic.to_owned()).with_source(Box::new(e))
        } else {
            Self::from_safe_message(kind, fallback.to_owned())
        }
    }
}

#[cfg(test)]
#[path = "error_tests.rs"]
mod tests;
