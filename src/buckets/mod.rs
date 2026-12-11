//! Bucket create, list, get, update and delete (`bucket-crud` R1–R10).
//!
//! [`BucketsClient`] is a view over a [`Client`]; every call goes through the shared executor
//! (`Client::send_api`) so auth refresh and transient retries apply uniformly (R9) and the
//! `accountId` comes from the session. Update serialization is the data-loss hot spot: `None`
//! omits a key (keep), `Some(empty)` sends `{}` / `[]` (clear) (R5, R6).

/// Default Object Lock retention settings (preview).
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub mod default_lock;

/// Typed CORS rules (preview).
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub mod cors;

/// Bucket notification rules (preview).
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub mod notifications;

/// Typed replication configuration (preview).
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub mod replication;

/// Merge-safe replication setup helpers (preview).
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub mod replication_helper;

/// Typed lifecycle rules (preview).
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(feature = "unstable-data-plane")]
pub mod lifecycle;

use crate::client::Client;
use crate::error::Error;
use crate::types::bucket::ListBucketsResponse;
use crate::types::{AccountId, BucketId, BucketType};
use bytes::Bytes;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeMap;

pub use crate::types::bucket::Bucket;

fn file_lock_not_enabled(value: &Option<bool>) -> bool {
    *value != Some(true)
}

/// Parameters for [`BucketsClient::create`]. Unset optional fields are omitted from the request.
/// Build with `..Default::default()` so new fields do not break callers.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BucketCreate {
    /// Visibility; `None` sends `allPrivate`.
    pub bucket_type: Option<BucketType>,
    /// Caller-defined bucket info.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bucket_info: Option<BTreeMap<String, String>>,
    /// Lifecycle rules (untyped until the lifecycle feature owns them).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle_rules: Option<Vec<Value>>,
    /// CORS rules (untyped until the CORS feature owns them).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cors_rules: Option<Vec<Value>>,
    /// Whether to enable Object Lock on the new bucket. False is omitted, not a disable request.
    #[serde(skip_serializing_if = "file_lock_not_enabled")]
    pub file_lock_enabled: Option<bool>,
    /// Default server-side encryption, when explicitly set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_server_side_encryption: Option<crate::types::DefaultServerSideEncryption>,
    /// Replication configuration (untyped).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replication_configuration: Option<Value>,
}

/// ```compile_fail
/// use b2_sdk::buckets::BucketUpdate;
/// let _ = BucketUpdate { ..Default::default() };
/// ```
/// Parameters for [`BucketsClient::update`]. `None` keeps the stored value; `Some(empty)` clears
/// `bucket_info`, `cors_rules` or `lifecycle_rules`.
/// Create with `BucketUpdate::default()`, then assign the desired public fields.
///
/// ```
/// use b2_sdk::buckets::BucketUpdate;
/// let mut update = BucketUpdate::default();
/// update.if_revision_is = Some(1);
/// assert_eq!(update.if_revision_is, Some(1));
/// ```
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct BucketUpdate {
    /// New visibility type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bucket_type: Option<BucketType>,
    /// Replacement bucket info; an empty map clears it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bucket_info: Option<BTreeMap<String, String>>,
    /// Replacement CORS rules; an empty list clears them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cors_rules: Option<Vec<Value>>,
    /// Replacement lifecycle rules; an empty list clears them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle_rules: Option<Vec<Value>>,
    /// Replication settings; omitted leaves the current configuration unchanged.
    #[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
    #[cfg(feature = "unstable-data-plane")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replication_configuration: Option<Value>,
    /// Request Object Lock enablement; false is omitted and cannot disable Object Lock.
    /// Enabling reads the bucket first and requires `listBuckets` and `readBucketRetentions`.
    /// If `ifRevisionIs` was not supplied, the SDK pins the observed revision, so a concurrent
    /// update can cause a conflict instead of last-writer-wins.
    #[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
    #[cfg(feature = "unstable-data-plane")]
    #[serde(skip_serializing_if = "file_lock_not_enabled")]
    pub file_lock_enabled: Option<bool>,
    /// Keep, set or clear the bucket's default retention.
    #[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
    #[cfg(feature = "unstable-data-plane")]
    #[serde(skip_serializing_if = "default_lock::RetentionUpdate::is_keep")]
    pub default_retention: default_lock::RetentionUpdate,
    /// Set the bucket's default server-side encryption; omission preserves it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_server_side_encryption: Option<crate::types::DefaultServerSideEncryption>,
    /// Optimistic lock: the update fails with a conflict unless the bucket is at this revision.
    /// Pass `bucket.revision` to mirror blazer's always-send behavior.
    #[serde(rename = "ifRevisionIs", skip_serializing_if = "Option::is_none")]
    pub if_revision_is: Option<i64>,
}

/// Optional filters for [`BucketsClient::list`].
#[derive(Debug, Clone, Default)]
pub struct BucketFilter {
    /// Match one bucket ID.
    pub bucket_id: Option<BucketId>,
    /// Match one exact bucket name.
    pub bucket_name: Option<String>,
    /// Match any of these types.
    pub bucket_types: Option<Vec<BucketType>>,
}

/// The result of [`BucketsClient::create`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CreatedBucket {
    /// The created, or already existing, bucket.
    pub bucket: Bucket,
    /// `true` when a same-name bucket already existed: nothing was created and none of the
    /// attributes passed were applied.
    pub existed: bool,
}

/// Bucket operations over a shared [`Client`].
#[derive(Debug, Clone)]
pub struct BucketsClient {
    client: Client,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateBody<'a> {
    account_id: &'a AccountId,
    bucket_name: &'a str,
    #[serde(flatten)]
    create: &'a BucketCreate,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListBody<'a> {
    account_id: &'a AccountId,
    #[serde(skip_serializing_if = "Option::is_none")]
    bucket_id: Option<&'a BucketId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bucket_name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bucket_types: Option<&'a [BucketType]>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateBody<'a> {
    account_id: &'a AccountId,
    bucket_id: &'a BucketId,
    #[serde(flatten)]
    update: &'a BucketUpdate,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DeleteBody<'a> {
    account_id: &'a AccountId,
    bucket_id: &'a BucketId,
}

impl BucketsClient {
    pub(crate) fn new(client: Client) -> Self {
        Self { client }
    }

    /// Sends one bucket API call and parses a success body; a non-success status becomes the
    /// service error with its B2 code preserved.
    async fn call<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        endpoint: &str,
        request: &Req,
    ) -> Result<Resp, Error> {
        let body = serde_json::to_vec(request)
            .map_err(|e| Error::serialization(format!("encoding {endpoint} request: {e}")))?;
        let response = self.client.send_api(endpoint, Bytes::from(body)).await?;
        if !response.status().is_success() {
            return Err(Error::from_api_response(&response));
        }
        serde_json::from_slice(response.body())
            .map_err(|e| Error::serialization(format!("parsing {endpoint} response: {e}")))
    }

    /// Creates the bucket `name`, or returns the existing same-name bucket untouched.
    ///
    /// Looks the name up first (matching blazer's `NewBucket`); on a hit nothing is created and
    /// `attrs` are not applied, which `existed` reports. A `duplicate_bucket_name` 409 from a race
    /// with another creator is surfaced, not retried.
    pub async fn create(&self, name: &str, attrs: BucketCreate) -> Result<CreatedBucket, Error> {
        #[cfg(feature = "unstable-data-plane")]
        cors::validate_rules(attrs.cors_rules.as_deref())?;
        #[cfg(feature = "unstable-data-plane")]
        lifecycle::validate_rules(attrs.lifecycle_rules.as_deref())?;
        #[cfg(feature = "unstable-data-plane")]
        replication::validate_configuration(attrs.replication_configuration.as_ref())?;
        let filter = BucketFilter {
            bucket_name: Some(name.to_string()),
            ..Default::default()
        };
        if let Some(bucket) = self
            .list(&filter)
            .await?
            .into_iter()
            .find(|b| b.bucket_name == name)
        {
            return Ok(CreatedBucket {
                bucket,
                existed: true,
            });
        }
        let account_id = self.client.account_id();
        let mut create = attrs;
        create.bucket_type.get_or_insert(BucketType::AllPrivate);
        #[allow(unused_mut)]
        let mut bucket: Bucket = self
            .call(
                "b2_create_bucket",
                &CreateBody {
                    account_id: &account_id,
                    bucket_name: name,
                    create: &create,
                },
            )
            .await?;
        #[cfg(feature = "unstable-data-plane")]
        bucket.capture_identity();
        Ok(CreatedBucket {
            bucket,
            existed: false,
        })
    }

    /// Lists the buckets visible to the key, narrowed by `filter`.
    ///
    /// A key restricted to specific buckets never gets an unfiltered request (the service answers
    /// 401): with no ID/name filter, one request per allowed bucket is issued and merged. Allowed
    /// entries whose bucket was deleted (no name) are skipped.
    pub async fn list(&self, filter: &BucketFilter) -> Result<Vec<Bucket>, Error> {
        let account_id = self.client.account_id();
        let types = filter.bucket_types.as_deref();
        let unscoped = filter.bucket_id.is_none() && filter.bucket_name.is_none();
        let restricted = self.client.allowed().buckets.filter(|_| unscoped);

        let Some(allowed) = restricted else {
            let resp: ListBucketsResponse = self
                .call(
                    "b2_list_buckets",
                    &ListBody {
                        account_id: &account_id,
                        bucket_id: filter.bucket_id.as_ref(),
                        bucket_name: filter.bucket_name.as_deref(),
                        bucket_types: types,
                    },
                )
                .await?;
            #[allow(unused_mut)]
            let mut buckets = resp.buckets;
            #[cfg(feature = "unstable-data-plane")]
            for bucket in &mut buckets {
                bucket.capture_identity();
            }
            return Ok(buckets);
        };
        let mut out = Vec::new();
        for entry in allowed.iter().filter(|e| e.name.is_some()) {
            let resp: ListBucketsResponse = self
                .call(
                    "b2_list_buckets",
                    &ListBody {
                        account_id: &account_id,
                        bucket_id: Some(&entry.id),
                        bucket_name: None,
                        bucket_types: types,
                    },
                )
                .await?;
            #[allow(unused_mut)]
            let mut buckets = resp.buckets;
            #[cfg(feature = "unstable-data-plane")]
            for bucket in &mut buckets {
                bucket.capture_identity();
            }
            out.extend(buckets);
        }
        Ok(out)
    }

    /// Looks a bucket up by exact name; a missing bucket is a not-found error
    /// ([`Error::is_not_found`]).
    pub async fn get(&self, name: &str) -> Result<Bucket, Error> {
        let filter = BucketFilter {
            bucket_name: Some(name.to_string()),
            ..Default::default()
        };
        self.list(&filter)
            .await?
            .into_iter()
            .find(|b| b.bucket_name == name)
            .ok_or_else(|| {
                Error::api_status(404, format!("bucket {name} not found")).with_code("not_found")
            })
    }

    /// Updates a bucket, sending only the fields set in `update`.
    ///
    /// Enabling Object Lock reads the bucket first, requiring `listBuckets` and
    /// `readBucketRetentions`. A partial replication update also reads it first, requiring
    /// `listBuckets` and `readBucketReplications`. If the caller did not set `ifRevisionIs`,
    /// these read-modify-write paths pin the observed revision to avoid overwriting concurrent
    /// changes. If the read fails, the typed unreadable error retains the original error as its
    /// source; downcast `std::error::Error::source()` to `Error` to inspect its status and retry
    /// classification. The outer unreadable error itself is not retryable. A stale revision fails with
    /// [`Error::is_conflict`] and is not retried. Other
    /// updates use last-writer-wins unless the caller supplies a revision.
    pub async fn update(
        &self,
        bucket_id: &BucketId,
        #[allow(unused_mut)] mut update: BucketUpdate,
    ) -> Result<Bucket, Error> {
        #[cfg(feature = "unstable-data-plane")]
        cors::validate_rules(update.cors_rules.as_deref())?;
        #[cfg(feature = "unstable-data-plane")]
        lifecycle::validate_rules(update.lifecycle_rules.as_deref())?;
        #[cfg(feature = "unstable-data-plane")]
        replication::validate_configuration(update.replication_configuration.as_ref())?;
        #[cfg(feature = "unstable-data-plane")]
        default_lock::validate_update(&update.default_retention)?;
        #[cfg(feature = "unstable-data-plane")]
        self.merge_replication(bucket_id, &mut update).await?;
        #[cfg(feature = "unstable-data-plane")]
        self.prepare_file_lock(bucket_id, &mut update).await?;
        let account_id = self.client.account_id();
        #[allow(unused_mut)]
        let mut bucket: Bucket = self
            .call(
                "b2_update_bucket",
                &UpdateBody {
                    account_id: &account_id,
                    bucket_id,
                    update: &update,
                },
            )
            .await?;
        #[cfg(feature = "unstable-data-plane")]
        bucket.capture_identity();
        Ok(bucket)
    }

    /// Deletes an empty bucket. Irreversible, and there is no confirmation. A non-empty bucket
    /// fails with `cannot_delete_non_empty_bucket` (see [`Error::b2_code`]); emptying it is the
    /// caller's job.
    pub async fn delete(&self, bucket_id: &BucketId) -> Result<Bucket, Error> {
        let account_id = self.client.account_id();
        self.call(
            "b2_delete_bucket",
            &DeleteBody {
                account_id: &account_id,
                bucket_id,
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests;
