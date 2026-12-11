//! Server-side copies of file versions and large-file parts.
use crate::encryption::SseCustomerKey;
use crate::error::Error;
use crate::files::{FileVersion, FilesClient};
use crate::types::{BucketId, FileId};
use bytes::Bytes;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::str::FromStr;

/// An inclusive range to copy.
#[derive(Debug, Clone, Copy)]
pub struct CopyRange {
    start: u64,
    end: u64,
}
impl CopyRange {
    /// Construct an inclusive range, rejecting inverted bounds.
    pub fn new(start: u64, end: u64) -> Result<Self, Error> {
        if start > end {
            return Err(Error::invalid_config("invalid copy range"));
        }
        Ok(Self { start, end })
    }
    pub(super) fn bounds(self) -> (u64, u64) {
        (self.start, self.end)
    }
    fn wire(self) -> String {
        format!("bytes={}-{}", self.start, self.end)
    }
}
impl FromStr for CopyRange {
    type Err = Error;
    fn from_str(value: &str) -> Result<Self, Error> {
        let (start, end) = value
            .strip_prefix("bytes=")
            .and_then(|v| v.split_once('-'))
            .ok_or_else(|| Error::invalid_config("invalid copy range"))?;
        if start.is_empty()
            || end.is_empty()
            || !start.bytes().all(|b| b.is_ascii_digit())
            || !end.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(Error::invalid_config("invalid copy range"));
        }
        let start = start
            .parse()
            .map_err(|_| Error::invalid_config("invalid copy range"))?;
        let end = end
            .parse()
            .map_err(|_| Error::invalid_config("invalid copy range"))?;
        Self::new(start, end)
    }
}
/// Copy source metadata or completely replace it. `Debug` redacts replacement file info.
#[derive(Clone, Default)]
#[non_exhaustive]
pub enum CopyMetadata {
    /// Retain the source's metadata. With SSE-C re-keying, the SDK reads source metadata and
    /// switches to replacement when the key ID changes; lookup errors or a missing source content
    /// type can therefore fail the copy before the copy request.
    #[default]
    Copy,
    /// Replace the content type and the complete info map.
    Replace {
        /// Nonempty content type.
        content_type: String,
        /// The complete destination file-info map.
        info: BTreeMap<String, String>,
    },
}
/// Options for copying a file version. `Debug` redacts customer keys and key labels.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct CopyOptions {
    range: Option<CopyRange>,
    metadata: CopyMetadata,
    source_sse: Option<CopyKey>,
    destination_sse: Option<CopyKey>,
    destination_sse_b2: bool,
}
#[derive(Clone)]
struct CopyKey {
    key: SseCustomerKey,
    id: Option<String>,
}
impl CopyKey {
    fn effective_id(&self) -> Result<Option<&str>, Error> {
        let on_key = self.key.key_id();
        let legacy = self.id.as_deref();
        if let (Some(on_key), Some(legacy)) = (on_key, legacy)
            && on_key != legacy
        {
            return Err(Error::invalid_config("conflicting SSE-C key IDs"));
        }
        if let Some(legacy) = legacy {
            let id = crate::encryption::KeyId::new(legacy)?;
            self.key.clone().with_key_id(id)?;
        }
        Ok(on_key.or(legacy))
    }
}
impl CopyOptions {
    /// Copy only this inclusive range.
    ///
    /// ```
    /// # use b2_sdk::files::copy::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: CopyOptions, range: CopyRange) {
    /// let options = options.with_range(range);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_range(mut self, range: CopyRange) -> Self {
        self.range = Some(range);
        self
    }
    /// Select the metadata directive.
    ///
    /// ```
    /// # use b2_sdk::files::copy::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: CopyOptions, metadata: CopyMetadata) {
    /// let options = options.with_metadata(metadata);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_metadata(mut self, metadata: CopyMetadata) -> Self {
        self.metadata = metadata;
        self
    }
    /// Supply the source SSE-C key and its optional file-info key ID.
    /// If both the key and this argument carry an ID, they must match.
    ///
    /// ```
    /// # use b2_sdk::files::copy::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: CopyOptions, key: SseCustomerKey, key_id: Option<String>) {
    /// let options = options.with_source_sse(key, key_id);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_source_sse(mut self, key: SseCustomerKey, key_id: Option<String>) -> Self {
        self.source_sse = Some(CopyKey { key, id: key_id });
        self
    }
    /// Encrypt the destination with Backblaze-managed AES256 encryption.
    ///
    /// ```
    /// # use b2_sdk::files::copy::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: CopyOptions) {
    /// let options = options.with_destination_sse_b2();
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_destination_sse_b2(mut self) -> Self {
        self.destination_sse_b2 = true;
        self
    }
    /// Supply the destination SSE-C key and its optional file-info key ID.
    /// If both the key and this argument carry an ID, they must match.
    ///
    /// ```
    /// # use b2_sdk::files::copy::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: CopyOptions, key: SseCustomerKey, key_id: Option<String>) {
    /// let options = options.with_destination_sse(key, key_id);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_destination_sse(mut self, key: SseCustomerKey, key_id: Option<String>) -> Self {
        self.destination_sse = Some(CopyKey { key, id: key_id });
        self
    }
}
/// Options for copying a part of a file version.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct CopyPartOptions {
    range: Option<CopyRange>,
    source_sse: Option<SseCustomerKey>,
    destination_sse: Option<SseCustomerKey>,
}
impl CopyPartOptions {
    /// Supply the customer key used to encrypt the source version.
    ///
    /// ```
    /// # use b2_sdk::files::copy::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: CopyPartOptions, key: SseCustomerKey) {
    /// let options = options.with_source_sse(key);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_source_sse(mut self, key: SseCustomerKey) -> Self {
        self.source_sse = Some(key);
        self
    }
    /// Supply the customer key used to start the destination large file.
    ///
    /// ```
    /// # use b2_sdk::files::copy::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: CopyPartOptions, key: SseCustomerKey) {
    /// let options = options.with_destination_sse(key);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_destination_sse(mut self, key: SseCustomerKey) -> Self {
        self.destination_sse = Some(key);
        self
    }
    /// Copy only this inclusive range.
    ///
    /// ```
    /// # use b2_sdk::files::copy::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: CopyPartOptions, range: CopyRange) {
    /// let options = options.with_range(range);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_range(mut self, range: CopyRange) -> Self {
        self.range = Some(range);
        self
    }
}
/// Validated copy-part response.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct CopiedPart {
    /// Destination large-file ID.
    pub file_id: FileId,
    /// Part number.
    pub part_number: u32,
    /// Size of this part.
    pub content_length: u64,
    /// SHA-1 reported for the part.
    pub content_sha1: String,
}
fn encryption_body(key: &SseCustomerKey) -> Result<serde_json::Value, Error> {
    let headers = key.headers()?;
    let get = |name| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| Error::invalid_config("invalid SSE-C key header"))
    };
    Ok(
        serde_json::json!({"mode":"SSE-C", "algorithm":"AES256", "customerKey":get("x-bz-server-side-encryption-customer-key")?, "customerKeyMd5":get("x-bz-server-side-encryption-customer-key-md5")?}),
    )
}
fn rewrite_key_id(
    info: &mut BTreeMap<String, String>,
    destination: Option<&str>,
    reject_conflicts: bool,
) -> Result<(), Error> {
    if reject_conflicts
        && info.iter().any(|(key, value)| {
            key.eq_ignore_ascii_case("sse_c_key_id") && Some(value.as_str()) != destination
        })
    {
        return Err(Error::invalid_config(
            "replacement SSE-C key ID must match the destination key ID",
        ));
    }
    info.retain(|key, _| !key.eq_ignore_ascii_case("sse_c_key_id"));
    if let Some(id) = destination {
        info.insert("sse_c_key_id".into(), id.into());
    }
    Ok(())
}
fn copy_has_sse_key(options: &CopyOptions) -> bool {
    options.source_sse.is_some() || options.destination_sse.is_some()
}

impl FilesClient {
    /// Copy a file server-side. Retrying a copy can create an additional version if a response is lost.
    pub async fn copy(
        &self,
        source: &FileId,
        destination: &BucketId,
        name: &str,
        options: CopyOptions,
    ) -> Result<FileVersion, Error> {
        if name.is_empty() || name.len() > 1024 {
            return Err(Error::invalid_config("invalid destination file name"));
        }
        if options.destination_sse_b2 && options.destination_sse.is_some() {
            return Err(Error::invalid_config(
                "SSE-B2 and SSE-C cannot both encrypt the destination",
            ));
        }
        let source_id = options
            .source_sse
            .as_ref()
            .map(CopyKey::effective_id)
            .transpose()?
            .flatten();
        let destination_id = options
            .destination_sse
            .as_ref()
            .map(CopyKey::effective_id)
            .transpose()?
            .flatten();
        let has_key = copy_has_sse_key(&options);
        let mut secret_headers = http::HeaderMap::new();
        for key in [
            options.source_sse.as_ref(),
            options.destination_sse.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            for (name, value) in &key.key.headers()? {
                secret_headers.append(name, value.clone());
            }
        }
        let rewrite = options.destination_sse.is_some()
            || source_id.is_some()
            || (options.destination_sse_b2 && options.source_sse.is_some());
        let mut metadata = options.metadata;
        if rewrite && matches!(metadata, CopyMetadata::Copy) {
            let source_info = self
                .info_by_id(source)
                .await
                .map_err(|error| error.redact_sse_response(&secret_headers))?;
            let mut info = source_info.version.file_info;
            let existing: Vec<_> = info
                .iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case("sse_c_key_id"))
                .map(|(_, value)| value.as_str())
                .collect();
            let same = match destination_id {
                Some(id) => !existing.is_empty() && existing.iter().all(|value| *value == id),
                None => existing.is_empty(),
            };
            if !same {
                if source_info.version.content_type.is_empty() {
                    return Err(Error::invalid_config(
                        "source content type must not be empty",
                    ));
                }
                rewrite_key_id(&mut info, destination_id, false)?;
                metadata = CopyMetadata::Replace {
                    content_type: source_info.version.content_type,
                    info,
                };
            }
        } else if rewrite
            && !(options.destination_sse_b2 && options.source_sse.is_some())
            && let CopyMetadata::Replace { ref mut info, .. } = metadata
        {
            rewrite_key_id(info, destination_id, true)?;
        }
        let mut body = serde_json::json!({"sourceFileId": source, "destinationBucketId": destination, "fileName": name});
        if let Some(key) = &options.source_sse {
            body["sourceServerSideEncryption"] = encryption_body(&key.key)?;
        }
        if let Some(key) = &options.destination_sse {
            body["destinationServerSideEncryption"] = encryption_body(&key.key)?;
        }
        if options.destination_sse_b2 {
            body["destinationServerSideEncryption"] =
                serde_json::json!({"mode":"SSE-B2","algorithm":"AES256"});
        }
        if let Some(range) = options.range {
            body["range"] = range.wire().into();
        }
        match metadata {
            CopyMetadata::Copy => body["metadataDirective"] = "COPY".into(),
            CopyMetadata::Replace { content_type, info } => {
                if content_type.is_empty() {
                    return Err(Error::invalid_config(
                        "replacement content type must not be empty",
                    ));
                }
                body["metadataDirective"] = "REPLACE".into();
                body["contentType"] = content_type.into();
                body["fileInfo"] = serde_json::to_value(info)
                    .map_err(|_| Error::serialization("encoding copy metadata"))?;
            }
        }
        let response = self
            .client
            .send_api("b2_copy_file", Bytes::from(body.to_string()))
            .await
            .map_err(|error| {
                if has_key {
                    error.redact_sse_response(&secret_headers)
                } else {
                    error
                }
            })?;
        if !response.status().is_success() {
            let error = Error::from_api_response(&response);
            let error = if has_key {
                error.redact_sse_response(&secret_headers)
            } else {
                error
            };
            return Err(if error.b2_code() == Some("source_too_large") {
                error.with_copy_size_hint()
            } else {
                error
            });
        }
        serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("parsing copied file"))
    }
    /// Copy a file range into one part of an unfinished large file.
    pub async fn copy_part(
        &self,
        source: &FileId,
        large: &FileId,
        part: u32,
        options: CopyPartOptions,
    ) -> Result<CopiedPart, Error> {
        if !(1..=10_000).contains(&part) {
            return Err(Error::invalid_config("invalid part number"));
        }
        let mut body =
            serde_json::json!({"sourceFileId": source, "largeFileId": large, "partNumber": part});
        if let Some(range) = options.range {
            body["range"] = range.wire().into();
        }
        let mut secret_headers = http::HeaderMap::new();
        for (field, key) in [
            ("sourceServerSideEncryption", options.source_sse.as_ref()),
            (
                "destinationServerSideEncryption",
                options.destination_sse.as_ref(),
            ),
        ] {
            if let Some(key) = key {
                body[field] = encryption_body(key)?;
                for (name, value) in &key.headers()? {
                    secret_headers.append(name, value.clone());
                }
            }
        }
        let redact = |error: Error| {
            if secret_headers.is_empty() {
                error
            } else {
                error.redact_sse_response(&secret_headers)
            }
        };
        let response = self
            .client
            .send_api("b2_copy_part", Bytes::from(body.to_string()))
            .await
            .map_err(redact)?;
        if !response.status().is_success() {
            return Err(redact(Error::from_api_response(&response)));
        }
        let result: CopiedPart = serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("parsing copied part"))?;
        if result.file_id != *large
            || result.part_number != part
            || !(1..=5_000_000_000).contains(&result.content_length)
            || result.content_sha1.is_empty()
        {
            return Err(Error::serialization("invalid copied part response"));
        }
        Ok(result)
    }
}

impl std::fmt::Debug for CopyKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CopyKey")
            .field("key", &self.key)
            .field("id", &self.id.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

impl std::fmt::Debug for CopyMetadata {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Copy => f.write_str("Copy"),
            Self::Replace { content_type, .. } => f
                .debug_struct("Replace")
                .field("content_type", content_type)
                .field("info", &"[REDACTED]")
                .finish(),
        }
    }
}

#[cfg(test)]
#[path = "files_server_side_copy_tests.rs"]
mod files_server_side_copy_tests;
