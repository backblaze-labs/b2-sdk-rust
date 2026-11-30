//! Bucket wire types.

use super::{AccountId, BucketId, BucketType};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// A bucket as returned by `b2_list_buckets`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// Default server-side encryption setting, untyped until its feature owns it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_server_side_encryption: Option<Value>,
    /// Object Lock settings behind the read-authorization envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_lock_configuration: Option<ReadAuthorized>,
    /// Replication settings behind the read-authorization envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replication_configuration: Option<ReadAuthorized>,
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
