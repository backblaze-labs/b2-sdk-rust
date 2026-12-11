//! File wire types.

use super::{AccountId, B2TimestampMillis, BucketId, ContentSha1, FileAction, FileId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A file version, as returned by `b2_upload_file` and in listings.
/// `Debug` redacts file info, which can contain SSE-C key labels; explicit fields and JSON retain it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct FileVersion {
    /// Owning account.
    pub account_id: AccountId,
    /// What produced this version.
    pub action: FileAction,
    /// Containing bucket.
    pub bucket_id: BucketId,
    /// Size in bytes.
    pub content_length: u64,
    /// MD5; `None` for a large file.
    pub content_md5: Option<String>,
    /// SHA-1, or the `none` placeholder for a large file.
    pub content_sha1: ContentSha1,
    /// MIME type.
    pub content_type: String,
    /// The file version ID.
    pub file_id: FileId,
    /// Caller-defined file info.
    pub file_info: BTreeMap<String, String>,
    /// The (decoded) file name.
    pub file_name: String,
    /// Server-reported encryption mode, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_side_encryption: Option<Box<super::Encryption>>,
    /// Retention envelope, absent when B2 omits it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_retention: Option<Box<super::bucket::ReadAuthorized>>,
    /// Legal-hold envelope, absent when B2 omits it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legal_hold: Option<Box<super::bucket::ReadAuthorized>>,
    /// Upload time.
    pub upload_timestamp: B2TimestampMillis,
}

/// The `b2_list_file_names` response.
#[cfg_attr(docsrs, doc(cfg(feature = "unstable-data-plane")))]
#[cfg(any(test, feature = "unstable-data-plane"))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ListFileNamesResponse {
    /// The files on this page.
    pub files: Vec<FileVersion>,
    /// Continuation name; `None` on the last page.
    pub next_file_name: Option<String>,
}

impl std::fmt::Debug for FileVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileVersion")
            .field("account_id", &self.account_id)
            .field("action", &self.action)
            .field("bucket_id", &self.bucket_id)
            .field("content_length", &self.content_length)
            .field("content_md5", &self.content_md5)
            .field("content_sha1", &self.content_sha1)
            .field("content_type", &self.content_type)
            .field("file_id", &self.file_id)
            .field("file_info", &"[REDACTED]")
            .field("file_name", &self.file_name)
            .field("server_side_encryption", &self.server_side_encryption)
            .field("file_retention", &self.file_retention)
            .field("legal_hold", &self.legal_hold)
            .field("upload_timestamp", &self.upload_timestamp)
            .finish()
    }
}
