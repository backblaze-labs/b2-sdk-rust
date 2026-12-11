//! Bucket wire types.

#[cfg(feature = "unstable-data-plane")]
use super::BucketName;
use super::{AccountId, BucketId, BucketType};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// A bucket as returned by `b2_list_buckets`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Bucket {
    /// Owning account.
    pub account_id: AccountId,
    /// The bucket ID.
    pub bucket_id: BucketId,
    /// The bucket name.
    pub bucket_name: String,
    /// Visibility type.
    pub bucket_type: BucketType,
    /// Caller-defined bucket info.
    pub bucket_info: BTreeMap<String, String>,
    /// CORS rules, left untyped until the CORS feature owns them.
    pub cors_rules: Vec<Value>,
    /// Lifecycle rules, left untyped until the lifecycle feature owns them.
    pub lifecycle_rules: Vec<Value>,
    /// Revision counter.
    pub revision: i64,
    /// Readable default server-side encryption, if authorized and configured.
    #[serde(
        default,
        deserialize_with = "super::encryption::deserialize_bucket_default",
        serialize_with = "super::encryption::serialize_bucket_default",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_server_side_encryption: Option<super::Encryption>,
    /// Object Lock settings behind the read-authorization envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_lock_configuration: Option<ReadAuthorized>,
    /// Replication settings behind the read-authorization envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replication_configuration: Option<ReadAuthorized>,
    /// A private identity captured from a trusted bucket response, not serialized.
    #[cfg(feature = "unstable-data-plane")]
    #[serde(skip)]
    pub(crate) bound_ref: Option<BucketRef>,
}

// The binding is local provenance, not a wire field; preserve wire-value equality across serde.
impl PartialEq for Bucket {
    fn eq(&self, other: &Self) -> bool {
        self.account_id == other.account_id
            && self.bucket_id == other.bucket_id
            && self.bucket_name == other.bucket_name
            && self.bucket_type == other.bucket_type
            && self.bucket_info == other.bucket_info
            && self.cors_rules == other.cors_rules
            && self.lifecycle_rules == other.lifecycle_rules
            && self.revision == other.revision
            && self.default_server_side_encryption == other.default_server_side_encryption
            && self.file_lock_configuration == other.file_lock_configuration
            && self.replication_configuration == other.replication_configuration
    }
}

/// An immutable bucket ID/name pair captured from a trusted SDK response or session.
///
/// The fields are private; it cannot be built from unrelated strings or deserialized. A custom
/// transport or session store is trusted to supply authentic data.
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BucketRef {
    id: BucketId,
    name: BucketName,
}
#[cfg(feature = "unstable-data-plane")]
impl BucketRef {
    pub(crate) fn from_trusted(id: BucketId, name: &str) -> Option<Self> {
        Some(Self {
            id,
            name: BucketName::new(name).ok()?,
        })
    }
    /// The bucket ID used for authorization.
    pub fn id(&self) -> &BucketId {
        &self.id
    }
    /// The corresponding name used in native URLs.
    pub fn name(&self) -> &BucketName {
        &self.name
    }
}

#[cfg(feature = "unstable-data-plane")]
impl Bucket {
    /// Return the identity captured from a trusted SDK response, if present.
    ///
    /// Directly deserialized buckets and delete responses have no binding. Mutating public wire fields does not alter
    /// the captured identity. To restore a binding, obtain the bucket from the client again.
    ///
    /// ```no_run
    /// # async fn example(client: &b2_sdk::Client) -> Result<(), Box<dyn std::error::Error>> {
    /// let bucket = client.buckets().get("photos").await?;
    /// let reference = bucket.bucket_ref().ok_or("bucket has no bound identity")?;
    /// let url = client.urls().auth_url(&reference, "image.png", std::time::Duration::from_secs(60), None).await?;
    /// # let _ = url;
    /// # Ok(())
    /// # }
    /// ```
    pub fn bucket_ref(&self) -> Option<BucketRef> {
        self.bound_ref.clone()
    }
    pub(crate) fn capture_identity(&mut self) {
        self.bound_ref = BucketRef::from_trusted(self.bucket_id.clone(), &self.bucket_name);
    }
}

/// A setting wrapped in B2's `{isClientAuthorizedToRead, value}` envelope. `value` is `None` when
/// the key may not read the setting or it is unset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ReadAuthorized {
    /// Whether the calling key may read the setting.
    pub is_client_authorized_to_read: bool,
    /// The setting, untyped until its feature owns it.
    #[serde(default)]
    pub value: Option<Value>,
}

/// The `b2_list_buckets` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ListBucketsResponse {
    /// The buckets.
    pub buckets: Vec<Bucket>,
}

#[cfg(all(test, feature = "unstable-data-plane"))]
#[path = "bucket_tests.rs"]
mod tests;
