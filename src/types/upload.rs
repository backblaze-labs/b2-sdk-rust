//! Upload-URL wire types.

use super::BucketId;
use serde::{Deserialize, Serialize};

/// The `b2_get_upload_url` response.
///
/// `Debug` redacts the authorization token and query credentials in signed URLs. Public fields and
/// JSON serialization retain their raw values; use them only at intentional request boundaries.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct UploadUrlResponse {
    /// The bucket the URL uploads to.
    pub bucket_id: BucketId,
    /// The URL to POST file data to.
    pub upload_url: String,
    /// The upload authorization token.
    pub authorization_token: String,
}

impl std::fmt::Debug for UploadUrlResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UploadUrlResponse")
            .field("bucket_id", &self.bucket_id)
            .field("upload_url", &crate::secret::redact_url(&self.upload_url))
            .field("authorization_token", &"[REDACTED]")
            .finish()
    }
}
