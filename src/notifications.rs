//! Framework-independent B2 webhook verification and parsing.
//!
//! Verify the exact bytes received before parsing; re-encoding JSON changes the signature. A valid
//! signature does not prove freshness or uniqueness. Delivery is at least once, so applications
//! must deduplicate on `event_id` and apply any replay policy they need. Test deliveries are not
//! automatically trusted.
//!
//! Limit request reads before buffering, even when `Content-Length` is missing or untrusted:
//!
//! ```
//! use std::io::{self, Read};
//! use b2_sdk::notifications::MAX_WEBHOOK_BODY_SIZE;
//! fn read_capped(reader: impl Read) -> io::Result<Vec<u8>> {
//!     let mut body = Vec::new();
//!     reader.take((MAX_WEBHOOK_BODY_SIZE + 1) as u64).read_to_end(&mut body)?;
//!     if body.len() > MAX_WEBHOOK_BODY_SIZE {
//!         return Err(io::Error::new(io::ErrorKind::InvalidData, "webhook body too large"));
//!     }
//!     Ok(body)
//! }
//! assert_eq!(read_capped(&b"{}"[..])?, b"{}");
//! # Ok::<(), io::Error>(())
//! ```
use hmac::{Hmac, Mac};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::Sha256;
use std::fmt;
use zeroize::Zeroizing;

/// Maximum inbound webhook body size: 1 MiB.
pub const MAX_WEBHOOK_BODY_SIZE: usize = 1_048_576;
/// Signature header name; HTTP header lookup is case-insensitive.
pub const SIGNATURE_HEADER: &str = "X-Bz-Event-Notification-Signature";

/// Secret HMAC key bytes. The value is redacted in `Debug` and zeroized on drop.
pub struct WebhookSecret(Zeroizing<Vec<u8>>);
impl WebhookSecret {
    /// Wrap key bytes verbatim. Verification rejects an empty secret.
    pub fn new(secret: Vec<u8>) -> Self {
        Self(Zeroizing::new(secret))
    }
}
impl fmt::Debug for WebhookSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WebhookSecret([REDACTED])")
    }
}
/// A webhook verification or parsing error. Messages never include body, secret or signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WebhookError {
    /// Signature header malformed or HMAC mismatch.
    InvalidSignature,
    /// The HMAC key is empty.
    EmptySecret,
    /// The body exceeds the configured maximum.
    BodyTooLarge,
    /// The JSON body does not match the event envelope.
    InvalidPayload,
}
impl fmt::Display for WebhookError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidSignature => "invalid webhook signature",
            Self::EmptySecret => "empty webhook secret",
            Self::BodyTooLarge => "webhook body too large",
            Self::InvalidPayload => "invalid webhook payload",
        })
    }
}
impl std::error::Error for WebhookError {}

/// A known event kind or an unknown service value retained verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventType {
    /// An object was uploaded.
    ObjectCreatedUpload,
    /// An object version was deleted.
    ObjectDeletedDelete,
    /// A hide marker was created.
    HideMarkerCreatedHide,
    /// An event type not known to this SDK.
    Unknown(String),
}
impl Default for EventType {
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}
impl EventType {
    /// Return the wire value.
    pub fn as_str(&self) -> &str {
        match self {
            Self::ObjectCreatedUpload => "b2:ObjectCreated:Upload",
            Self::ObjectDeletedDelete => "b2:ObjectDeleted:Delete",
            Self::HideMarkerCreatedHide => "b2:HideMarkerCreated:Hide",
            Self::Unknown(value) => value,
        }
    }
}
impl Serialize for EventType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for EventType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "b2:ObjectCreated:Upload" => Self::ObjectCreatedUpload,
            "b2:ObjectDeleted:Delete" => Self::ObjectDeletedDelete,
            "b2:HideMarkerCreated:Hide" => Self::HideMarkerCreatedHide,
            _ => Self::Unknown(value),
        })
    }
}
/// One event. Absent fields default to empty or zero, or `None` for optional object data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct Event {
    /// Account identifier.
    pub account_id: String,
    /// Bucket identifier.
    pub bucket_id: String,
    /// Bucket name.
    pub bucket_name: String,
    /// Event ID, useful for caller-managed deduplication.
    pub event_id: String,
    /// Event time in milliseconds since the Unix epoch.
    pub event_timestamp: i64,
    /// Event type.
    pub event_type: EventType,
    /// Payload version.
    pub event_version: i64,
    /// Matching notification rule name.
    pub matched_rule_name: String,
    /// Object name.
    pub object_name: String,
    /// Object size when present. `None` does not identify event type; deletes have non-null sizes.
    pub object_size: Option<i64>,
    /// Object version ID when present.
    pub object_version_id: Option<String>,
}
#[derive(Deserialize)]
struct EventNotification {
    events: Vec<Event>,
}

fn hex_digit(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}
/// Verify the `v1=` signature over the exact raw body in constant time. The body limit, empty key,
/// header form, and digest are checked in that order. All signature failures share one error.
pub fn verify_signature(
    body: &[u8],
    header: &str,
    secret: &WebhookSecret,
) -> Result<(), WebhookError> {
    if body.len() > MAX_WEBHOOK_BODY_SIZE {
        return Err(WebhookError::BodyTooLarge);
    }
    if secret.0.is_empty() {
        return Err(WebhookError::EmptySecret);
    }
    let value = header.as_bytes();
    if value.len() != 67 || !value.starts_with(b"v1=") {
        return Err(WebhookError::InvalidSignature);
    }
    let mut signature = [0u8; 32];
    for (index, pair) in value[3..].as_chunks::<2>().0.iter().enumerate() {
        let high = hex_digit(pair[0]).ok_or(WebhookError::InvalidSignature)?;
        let low = hex_digit(pair[1]).ok_or(WebhookError::InvalidSignature)?;
        signature[index] = (high << 4) | low;
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.0.as_slice())
        .map_err(|_| WebhookError::EmptySecret)?;
    mac.update(body);
    mac.verify_slice(&signature)
        .map_err(|_| WebhookError::InvalidSignature)
}
/// Parse an event envelope without authenticating it. Call [`verify_signature`] first for untrusted
/// requests; absent, null or non-array `events` and malformed JSON are rejected.
pub fn parse_events(body: &[u8]) -> Result<Vec<Event>, WebhookError> {
    if body.len() > MAX_WEBHOOK_BODY_SIZE {
        return Err(WebhookError::BodyTooLarge);
    }
    let raw: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| WebhookError::InvalidPayload)?;
    let entries = raw
        .as_object()
        .and_then(|value| value.get("events"))
        .and_then(serde_json::Value::as_array)
        .ok_or(WebhookError::InvalidPayload)?;
    if entries.iter().any(|entry| !entry.is_object()) {
        return Err(WebhookError::InvalidPayload);
    }
    serde_json::from_value::<EventNotification>(raw)
        .map(|value| value.events)
        .map_err(|_| WebhookError::InvalidPayload)
}
/// Verify the raw request before parsing its events.
pub fn verify_and_parse(
    body: &[u8],
    header: &str,
    secret: &WebhookSecret,
) -> Result<Vec<Event>, WebhookError> {
    verify_signature(body, header, secret)?;
    parse_events(body)
}

#[cfg(test)]
#[path = "webhook_tests.rs"]
mod webhook_tests;
