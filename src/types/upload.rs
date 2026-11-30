//! Upload-URL wire types.

use super::BucketId;
use serde::{Deserialize, Serialize};

/// The `b2_get_upload_url` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
