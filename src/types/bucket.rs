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
}

/// The `b2_list_buckets` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ListBucketsResponse {
    /// The buckets.
    pub buckets: Vec<Bucket>,
}
