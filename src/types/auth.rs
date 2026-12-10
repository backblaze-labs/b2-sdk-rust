//! `b2_authorize_account` response (v4 nesting).

use super::{AccountId, B2TimestampMillis, BucketId, Capability};
use serde::{Deserialize, Serialize};

/// The `b2_authorize_account` response.
///
/// `Debug` and ordinary JSON serialization omit the authorization token.
/// The public field can be accessed at an intentional request boundary.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct AuthorizeAccountResponse {
    /// The account ID.
    pub account_id: AccountId,
    /// The account authorization token.
    #[serde(skip_serializing)]
    pub authorization_token: String,
    /// Key expiry; `None` for a key that does not expire.
    pub application_key_expiration_timestamp: Option<B2TimestampMillis>,
    /// Per-API details.
    pub api_info: ApiInfo,
}

/// The `apiInfo` object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ApiInfo {
    /// The Storage (Native) API details. Endpoint URLs are redacted in `Debug`.
    pub storage_api: StorageApi,
}

/// The Native API endpoints, part sizes and key restrictions returned by
/// [v4 authorization](https://www.backblaze.com/apidocs/b2-authorize-account).
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct StorageApi {
    /// Base URL for API calls.
    pub api_url: String,
    /// Base URL for downloads.
    pub download_url: String,
    /// S3-compatible endpoint.
    pub s3_api_url: String,
    /// Recommended large-file part size in bytes.
    pub recommended_part_size: u64,
    /// Smallest allowed part size in bytes.
    pub absolute_minimum_part_size: u64,
    /// The key's allowed buckets, capabilities and file-name prefix.
    pub allowed: Allowed,
}

/// The key's scope. A master key has `None` for `buckets` and `name_prefix`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Allowed {
    /// Buckets the key is restricted to; `None` means all.
    pub buckets: Option<Vec<AllowedBucket>>,
    /// Capabilities of the key.
    pub capabilities: Vec<Capability>,
    /// File-name prefix restriction.
    pub name_prefix: Option<String>,
}

/// A bucket a key is restricted to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct AllowedBucket {
    /// The bucket ID.
    pub id: BucketId,
    /// The bucket name; `None` when the bucket has been deleted.
    pub name: Option<String>,
}

impl std::fmt::Debug for AuthorizeAccountResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthorizeAccountResponse")
            .field("account_id", &self.account_id)
            .field("authorization_token", &"[REDACTED]")
            .field(
                "application_key_expiration_timestamp",
                &self.application_key_expiration_timestamp,
            )
            .field("api_info", &self.api_info)
            .finish()
    }
}

impl std::fmt::Debug for StorageApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageApi")
            .field("api_url", &crate::secret::redact_url(&self.api_url))
            .field(
                "download_url",
                &crate::secret::redact_url(&self.download_url),
            )
            .field("s3_api_url", &crate::secret::redact_url(&self.s3_api_url))
            .field("recommended_part_size", &self.recommended_part_size)
            .field(
                "absolute_minimum_part_size",
                &self.absolute_minimum_part_size,
            )
            .field("allowed", &self.allowed)
            .finish()
    }
}

#[cfg(test)]
#[path = "auth_tests.rs"]
mod tests;
