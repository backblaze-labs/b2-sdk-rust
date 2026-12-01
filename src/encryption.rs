//! Customer-managed encryption keys used on individual B2 requests.
//!
//! A customer key is never stored by B2; losing it makes encrypted data unrecoverable. The key and
//! its MD5 fingerprint are secret, and the value is zeroized when the last key handle is dropped.
use crate::error::Error;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use md5::{Digest, Md5};
use secrecy::{ExposeSecret, SecretBox};
use std::fmt;
use std::sync::Arc;
use zeroize::Zeroizing;

/// A 32-byte customer-managed SSE-C key. This type does not serialize or display the key.
#[derive(Clone)]
pub struct SseCustomerKey(Arc<SecretBox<[u8; 32]>>);

impl SseCustomerKey {
    /// Wrap a 32-byte key. B2 does not retain the key; callers must preserve it securely.
    pub fn new(key: [u8; 32]) -> Self {
        let key = Zeroizing::new(key);
        Self(Arc::new(SecretBox::new(Box::new(*key))))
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
