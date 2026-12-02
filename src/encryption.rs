//! Customer-managed encryption keys used on individual B2 requests.
//!
//! A customer key is never stored by B2; losing it makes encrypted data unrecoverable. The key and
//! its MD5 fingerprint are secret. The key storage owned by the handles is zeroized when the
//! last handle is dropped. Encoded wire copies held by HTTP and JSON buffers are not zeroized.
use crate::error::Error;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use md5::{Digest, Md5};
use secrecy::{ExposeSecret, SecretBox};
use std::fmt;
use std::sync::Arc;
use zeroize::Zeroizing;

/// Explicit server-side encryption requested for a transfer.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum EncryptionRequest {
    /// Backblaze-managed AES256 encryption.
    SseB2,
    /// Customer-managed AES256 encryption.
    SseC(SseCustomerKey),
}

/// Marker for Backblaze-managed AES256 encryption.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SseB2;
impl From<SseB2> for EncryptionRequest {
    fn from(_: SseB2) -> Self {
        Self::SseB2
    }
}
impl From<SseCustomerKey> for EncryptionRequest {
    fn from(key: SseCustomerKey) -> Self {
        Self::SseC(key)
    }
}

/// A caller-chosen, non-secret label for a customer-managed key.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyId(String);
impl KeyId {
    /// Validate a nonempty label without control characters. Pairing it with a key also rejects
    /// labels containing the key or its protocol checksum, including their usual encodings.
    pub fn new(value: impl Into<String>) -> Result<Self, Error> {
        let value = value.into();
        if value.is_empty() || value.chars().any(char::is_control) {
            return Err(Error::invalid_config("invalid SSE-C key ID"));
        }
        Ok(Self(value))
    }
    /// Return the caller-chosen label.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A 32-byte customer-managed SSE-C key. This type does not serialize or display the key.
#[derive(Clone)]
pub struct SseCustomerKey(Arc<SecretBox<[u8; 32]>>, Option<KeyId>);

impl SseCustomerKey {
    /// Wrap a 32-byte key. B2 does not retain the key; callers must preserve it securely.
    pub fn new(key: [u8; 32]) -> Self {
        let key = Zeroizing::new(key);
        Self(Arc::new(SecretBox::new(Box::new(*key))), None)
    }

    /// Attach a caller-assigned label that contains neither the key nor its protocol checksum,
    /// including raw bytes and their common base64 and hexadecimal encodings.
    pub fn with_key_id(mut self, id: KeyId) -> Result<Self, Error> {
        let key = self.0.expose_secret();
        let digest = Zeroizing::new(Md5::digest(key).to_vec());
        let key_b64 = Zeroizing::new(STANDARD.encode(key));
        let digest_b64 = Zeroizing::new(STANDARD.encode(digest.as_slice()));
        let hex = |bytes: &[u8]| -> Zeroizing<String> {
            let mut out = Zeroizing::new(String::with_capacity(bytes.len() * 2));
            use std::fmt::Write;
            for byte in bytes {
                let _ = write!(&mut *out, "{byte:02x}");
            }
            out
        };
        let key_hex = hex(key);
        let digest_hex = hex(&digest);
        let mut normalized_b64 = Zeroizing::new(String::with_capacity(id.as_str().len()));
        for character in id.as_str().chars() {
            normalized_b64.push(match character {
                '-' => '+',
                '_' => '/',
                other => other,
            });
        }
        let mut lowercase = Zeroizing::new(String::with_capacity(id.as_str().len()));
        lowercase.extend(
            id.as_str()
                .chars()
                .map(|character| character.to_ascii_lowercase()),
        );
        if id
            .as_str()
            .as_bytes()
            .windows(key.len())
            .any(|window| window == key)
            || normalized_b64.contains(key_b64.trim_end_matches('='))
            || normalized_b64.contains(digest_b64.trim_end_matches('='))
            || lowercase.contains(key_hex.as_str())
            || lowercase.contains(digest_hex.as_str())
        {
            return Err(Error::invalid_config(
                "SSE-C key ID must not contain key material",
            ));
        }
        self.1 = Some(id);
        Ok(self)
    }

    pub(crate) fn key_id(&self) -> Option<&str> {
        self.1.as_ref().map(KeyId::as_str)
    }

    pub(crate) fn headers(&self) -> Result<http::HeaderMap, Error> {
        // MD5 is required by the SSE-C wire protocol as a checksum, not for key derivation.
        let bytes = self.0.expose_secret();
        let encoded = Zeroizing::new(STANDARD.encode(bytes));
        let digest = Zeroizing::new(Md5::digest(bytes).to_vec());
        let digest_encoded = Zeroizing::new(STANDARD.encode(digest.as_slice()));
        let mut key = http::HeaderValue::from_str(&encoded)
            .map_err(|_| Error::invalid_config("invalid SSE-C key header"))?;
        let mut md5 = http::HeaderValue::from_str(&digest_encoded)
            .map_err(|_| Error::invalid_config("invalid SSE-C checksum header"))?;
        key.set_sensitive(true);
        md5.set_sensitive(true);
        let mut headers = http::HeaderMap::new();
        headers.insert(
            "x-bz-server-side-encryption-customer-algorithm",
            http::HeaderValue::from_static("AES256"),
        );
        headers.insert("x-bz-server-side-encryption-customer-key", key);
        headers.insert("x-bz-server-side-encryption-customer-key-md5", md5);
        Ok(headers)
    }
}
impl TryFrom<&[u8]> for SseCustomerKey {
    type Error = Error;
    fn try_from(bytes: &[u8]) -> Result<Self, Self::Error> {
        let key = Zeroizing::new(
            <[u8; 32]>::try_from(bytes)
                .map_err(|_| Error::invalid_config("SSE-C key must be exactly 32 bytes"))?,
        );
        Ok(Self::new(*key))
    }
}
impl fmt::Debug for SseCustomerKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SseCustomerKey([REDACTED])")
    }
}

impl fmt::Debug for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeyId([REDACTED])")
    }
}

#[cfg(test)]
mod debug_redaction_regression {
    use super::*;
    #[test]
    fn customer_key_and_id_debug_redact() {
        let id = KeyId::new("key-label-canary").unwrap();
        let key = SseCustomerKey::new([0x41; 32])
            .with_key_id(id.clone())
            .unwrap();
        for output in [
            format!("{id:?}"),
            format!("{id:#?}"),
            format!("{key:?}"),
            format!("{key:#?}"),
        ] {
            assert!(!output.contains("key-label-canary"), "key label leaked");
            assert!(!output.contains("QUFBQUFB"), "key bytes leaked");
            assert!(output.contains("[REDACTED]"));
        }
    }
}
