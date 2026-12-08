//! Upload-URL response types.

use super::BucketId;
use crate::Secret;
use serde::{Deserialize, Deserializer};

/// The `b2_get_upload_url` response. The upload token is redacted and this response cannot be
/// serialized, so formatting or serializing it cannot accidentally expose the credential.
/// Code migrating from a string token can call `authorization_token.expose()` only at the
/// request boundary; do not serialize this credential-bearing response.
#[derive(Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct UploadUrlResponse {
    /// The bucket the URL uploads to.
    pub bucket_id: BucketId,
    /// The URL to POST file data to.
    pub upload_url: String,
    /// The upload authorization token; explicitly expose it only to send an upload request.
    #[serde(deserialize_with = "deserialize_token")]
    pub authorization_token: Secret<String>,
}

fn deserialize_token<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Secret<String>, D::Error> {
    String::deserialize(deserializer).map(Secret::new)
}

impl std::fmt::Debug for UploadUrlResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UploadUrlResponse")
            .field("bucket_id", &self.bucket_id)
            .field("upload_url", &crate::secret::redact_url(&self.upload_url))
            .field("authorization_token", &self.authorization_token)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_url_debug_keeps_bucket_and_host_without_exposing_tokens() {
        let reply: UploadUrlResponse = serde_json::from_value(serde_json::json!({
            "bucketId": "test-bucket",
            "uploadUrl": "https://upload.example.invalid/?Authorization=url-credential-canary",
            "authorizationToken": "upload-credential-canary",
        }))
        .unwrap();
        let debug = format!("{reply:?}");
        assert!(debug.contains("test-bucket"));
        assert!(debug.contains("upload.example.invalid"));
        assert!(debug.contains("[REDACTED]"));
        assert!(!debug.contains("url-credential-canary"));
        assert!(!debug.contains("upload-credential-canary"));
    }
}
