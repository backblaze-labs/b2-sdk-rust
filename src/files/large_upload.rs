//! Internal sequential multipart implementation for known-length uploads.
use crate::error::Error;
use crate::files::FilesClient;
use crate::files::upload::{
    ReplayableSource, UploadBody, UploadOptions, UploadResult, UploadVerification,
};
use crate::retry::{self, CallClass};
use crate::transport::RequestBody;
use crate::types::{BucketId, Encryption, FileId, Sha1Digest, file::FileVersion};
use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;
use http::{HeaderValue, Request, header};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

enum PartPayload {
    Replayable {
        source: Arc<dyn ReplayableSource>,
        offset: u64,
        length: usize,
    },
    Buffered(Bytes),
}

// Keep the original UploadBody::reopen contract useful for downstream sources that
// cannot seek. The direct range hook avoids this prefix read when available.
struct LegacyRangeSource(Arc<dyn UploadBody>);

impl ReplayableSource for LegacyRangeSource {
    fn open_range(
        &self,
        offset: u64,
        length: u64,
    ) -> crate::transport::BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        Box::pin(async move {
            let stream = self.0.open().await?;
            let ranged = futures_util::stream::try_unfold(
                (stream, offset, length),
                |(mut stream, mut skip, left)| async move {
                    if left == 0 {
                        return Ok(None);
                    }
                    loop {
                        let Some(chunk) = stream.next().await else {
                            return Ok(None);
                        };
                        let chunk = chunk?;
                        if skip >= chunk.len() as u64 {
                            skip -= chunk.len() as u64;
                            continue;
                        }
                        let start = skip as usize;
                        let count = (left as usize).min(chunk.len() - start);
                        if count == 0 {
                            continue;
                        }
                        return Ok(Some((
                            chunk.slice(start..start + count),
                            (stream, 0, left - count as u64),
                        )));
                    }
                },
            );
            Ok(Box::pin(ranged) as RequestBody)
        })
    }
}

async fn part_attempt_body(
    payload: &PartPayload,
    digest: &str,
    meter: Option<crate::progress::Meter>,
    consumed: Arc<std::sync::atomic::AtomicBool>,
    stream_failure: Arc<std::sync::atomic::AtomicU8>,
    read_error: Arc<std::sync::Mutex<Option<std::io::Error>>>,
) -> Result<(RequestBody, usize, &'static str), Error> {
    match payload {
        PartPayload::Buffered(bytes) => {
            let bytes = bytes.clone();
            let size = bytes.len();
            let suffix = Bytes::copy_from_slice(digest.as_bytes());
            let stream = futures_util::stream::iter([bytes, suffix]).enumerate().map(
                move |(index, bytes)| {
                    if index == 0 {
                        if let Some(meter) = &meter {
                            meter.observe(bytes.len() as u64);
                        }
                    } else {
                        consumed.store(true, std::sync::atomic::Ordering::Release);
                    }
                    Ok(bytes)
                },
            );
            Ok((Box::pin(stream), size + 40, "hex_digits_at_end"))
        }
        PartPayload::Replayable {
            source,
            offset,
            length,
        } => {
            let stream = source
                .open_range(*offset, *length as u64)
                .await
                .map_err(|e| {
                    Error::stream_io("reopening upload body failed").with_source(Box::new(e))
                })?;
            let size = *length;
            let expected = digest.to_owned();
            let state = (stream, size, Sha1::new());
            let stream =
                futures_util::stream::try_unfold(state, move |(mut stream, mut left, mut hash)| {
                    let expected = expected.clone();
                    let consumed = consumed.clone();
                    let meter = meter.clone();
                    let stream_failure = stream_failure.clone();
                    let read_error = read_error.clone();
                    async move {
                        if left == 0 {
                            return Ok(None);
                        }
                        loop {
                            let chunk = match stream.next().await {
                                Some(Ok(chunk)) => chunk,
                                Some(Err(error)) => {
                                    let forwarded =
                                        std::io::Error::new(error.kind(), error.to_string());
                                    *read_error.lock().unwrap_or_else(|e| e.into_inner()) =
                                        Some(error);
                                    stream_failure.store(1, std::sync::atomic::Ordering::Release);
                                    return Err(forwarded);
                                }
                                None => {
                                    stream_failure.store(1, std::sync::atomic::Ordering::Release);
                                    return Err(std::io::Error::new(
                                        std::io::ErrorKind::UnexpectedEof,
                                        "reopened upload body shorter than part range",
                                    ));
                                }
                            };
                            let take = left.min(chunk.len());
                            let chunk = chunk.slice(..take);
                            if chunk.is_empty() {
                                continue;
                            }
                            hash.update(&chunk);
                            left -= take;
                            if let Some(meter) = &meter {
                                meter.observe(take as u64);
                            }
                            if left == 0 {
                                let actual = Sha1Digest(hash.clone().finalize().into()).to_string();
                                if actual != expected {
                                    stream_failure.store(2, std::sync::atomic::Ordering::Release);
                                    return Err(std::io::Error::new(
                                        std::io::ErrorKind::InvalidData,
                                        "upload source changed during part retry",
                                    ));
                                }
                                consumed.store(true, std::sync::atomic::Ordering::Release);
                            }
                            return Ok(Some((chunk, (stream, left, hash))));
                        }
                    }
                });
            Ok((Box::pin(stream), size, "prehashed"))
        }
    }
}

const LARGE_FILE_LIMIT_BYTES: u64 = 10_000_000_000_000;

fn checked_part_size(size: u64) -> Result<usize, Error> {
    // A byte buffer cannot exceed isize::MAX even when its length fits in usize.
    if size > isize::MAX as u64 {
        return Err(Error::invalid_config(
            "part size exceeds the platform allocation limit",
        ));
    }
    Ok(size as usize)
}

fn validate_large_layout(length: u64, part_size: u64) -> Result<u64, Error> {
    if part_size == 0 {
        return Err(Error::invalid_config("part size must not be zero"));
    }
    if length > LARGE_FILE_LIMIT_BYTES {
        return Err(Error::invalid_config(
            "large upload exceeds the 10 TB size limit",
        ));
    }
    let parts = length.div_ceil(part_size);
    if parts > 10_000 {
        return Err(Error::invalid_config(format!(
            "large upload requires a part size of at least {} bytes",
            length.div_ceil(10_000)
        )));
    }
    if parts < 2 {
        return Err(Error::invalid_config(
            "large upload requires at least two parts",
        ));
    }
    Ok(parts)
}

fn validate_unknown_part_count(completed_parts: usize, max_parts: usize) -> Result<(), Error> {
    if completed_parts >= max_parts {
        return Err(Error::invalid_config(format!(
            "unknown stream exceeds {max_parts} parts"
        )));
    }
    Ok(())
}

async fn hash_source<B: UploadBody>(
    body: &B,
    length: Option<u64>,
    max_bytes: u64,
) -> Result<Sha1Digest, Error> {
    let mut stream = body
        .open()
        .await
        .map_err(|e| Error::stream_io("opening upload body failed").with_source(Box::new(e)))?;
    let mut hash = Sha1::new();
    let mut count = 0u64;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk
            .map_err(|e| Error::stream_io("reading upload body failed").with_source(Box::new(e)))?;
        count = count
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| Error::stream_io("upload body length overflow"))?;
        if length.is_some_and(|length| count > length) {
            return Err(Error::stream_io("upload body exceeds declared length"));
        }
        if count > max_bytes {
            return Err(Error::invalid_config("upload exceeds the 10 TB size limit"));
        }
        hash.update(&chunk);
    }
    if length.is_some_and(|length| count != length) {
        return Err(Error::stream_io("upload body shorter than declared length"));
    }
    Ok(Sha1Digest(hash.finalize().into()))
}

fn check_part_task(result: Result<Result<(), Error>, tokio::task::JoinError>) -> Result<(), Error> {
    match result {
        Ok(result) => result,
        Err(_) => Err(Error::stream_io("multipart upload task failed")),
    }
}

async fn next_source_chunk(
    source: &mut RequestBody,
    tasks: &mut tokio::task::JoinSet<Result<(), Error>>,
) -> Result<Option<Result<Bytes, std::io::Error>>, Error> {
    loop {
        tokio::select! {
            joined = tasks.join_next(), if !tasks.is_empty() => {
                if let Some(joined) = joined { check_part_task(joined)?; }
            }
            chunk = source.next() => return Ok(chunk),
        }
    }
}

async fn wait_for_cancel(mut signal: tokio::sync::watch::Receiver<bool>) {
    loop {
        if *signal.borrow_and_update() {
            return;
        }
        if signal.changed().await.is_err() {
            return;
        }
    }
}

struct CancelOnDrop {
    client: crate::Client,
    id: Option<FileId>,
    runtime: Option<tokio::runtime::Handle>,
    tasks: Option<tokio::task::JoinSet<Result<(), Error>>>,
    cleanup_tracker: Option<crate::files::upload::CleanupTracker>,
}
impl CancelOnDrop {
    /// Cancel now, returning whether cleanup failed. Keep the guard armed across the await.
    async fn cancel(&mut self) -> bool {
        let Some(id) = &self.id else { return false };
        let failed = match tokio::time::timeout(
            std::time::Duration::from_secs(30),
            cancel_large_file(&self.client, id),
        )
        .await
        {
            Ok(Ok(response)) => !response.status().is_success(),
            _ => true,
        };
        self.id = None;
        failed
    }
}

pub(super) async fn cancel_large_file(
    client: &crate::Client,
    id: &FileId,
) -> Result<http::Response<Bytes>, Error> {
    let body = serde_json::json!({"fileId": id}).to_string();
    client
        .send_api("b2_cancel_large_file", Bytes::from(body))
        .await
}

/// Cancel a detached upload with a separate deadline for each API attempt.
pub(super) async fn cancel_large_file_in_background(
    client: &crate::Client,
    id: &FileId,
) -> Result<(), Error> {
    const ENDPOINT: &str = "b2_cancel_large_file";
    const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(60);
    let body = Bytes::from(serde_json::json!({"fileId": id}).to_string());
    let (policy, sleeper, seed) = client.upload_retry_settings();
    retry::run(
        policy,
        sleeper,
        CallClass::Api,
        retry::idempotency_of(ENDPOINT),
        seed,
        |_| async {
            let response =
                tokio::time::timeout(ATTEMPT_TIMEOUT, client.post_json(ENDPOINT, body.clone()))
                    .await
                    .map_err(|_| {
                        Error::timeout("background multipart cancel attempt timed out")
                    })??;
            if !response.status().is_success() {
                return Err(client.upload_response_error(&response, &[], None, false));
            }
            Ok(())
        },
    )
    .await
    .map_err(|error| error.with_orphaned_upload(id))
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let mut tasks = self.tasks.take();
        if let Some(tasks) = tasks.as_mut() {
            tasks.abort_all();
        }
        if let (Some(id), Some(handle)) = (self.id.take(), self.runtime.as_ref()) {
            let client = self.client.clone();
            let completion = self.cleanup_tracker.as_ref().map(|tracker| tracker.start());
            handle.spawn(async move {
                if let Some(tasks) = tasks.as_mut() {
                    while tasks.join_next().await.is_some() {}
                }
                let failed = cancel_large_file_in_background(&client, &id).await.is_err();
                if let Some(completion) = completion {
                    completion.complete(failed);
                }
            });
        }
    }
}

pub(super) struct LargeFileStart {
    file_id: FileId,
    secure_headers: Option<http::HeaderMap>,
    metadata_check: Result<(), Error>,
}

type ExistingParts = std::collections::BTreeMap<u64, (u64, String)>;

pub(super) struct FinishIdentity {
    pub(super) length: u64,
    pub(super) digest: Option<Sha1Digest>,
    pub(super) started_here: bool,
}

struct PartUploadSettings<'a> {
    length: u64,
    part_size: usize,
    concurrency: usize,
    expected_digest: Option<Sha1Digest>,
    secure_headers: Option<&'a http::HeaderMap>,
    reused_parts: Option<&'a ExistingParts>,
    progress: Option<crate::progress::Reporter>,
}

#[derive(Clone)]
struct PartEndpoint {
    url: String,
    token: crate::Secret<String>,
}

/// Filters for unfinished large-file listing.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct ListUnfinishedOptions {
    prefix: Option<String>,
    page_size: Option<u32>,
}
impl ListUnfinishedOptions {
    /// Restrict results to names starting with this prefix.
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = Some(prefix.into());
        self
    }
    /// Set the page size, from 1 to 100.
    pub fn page_size(mut self, size: u32) -> Self {
        self.page_size = Some(size);
        self
    }
}

/// Options for listing uploaded parts.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct ListPartsOptions {
    page_size: Option<u32>,
}
impl ListPartsOptions {
    /// Set the number of parts per page, from 1 to 1000.
    pub fn page_size(mut self, size: u32) -> Self {
        self.page_size = Some(size);
        self
    }
}

/// Metadata for a part of an unfinished large file.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Part {
    /// The unfinished file identifier.
    pub file_id: FileId,
    /// The one-based part number.
    pub part_number: u32,
    /// The number of bytes in the part.
    pub content_length: u64,
    /// The part's SHA-1 digest.
    pub content_sha1: String,
}

async fn parts_page(
    client: &crate::Client,
    request: serde_json::Value,
) -> Result<serde_json::Value, Error> {
    let response = client
        .send_api("b2_list_parts", Bytes::from(request.to_string()))
        .await?;
    if !response.status().is_success() {
        return Err(Error::from_api_response(&response));
    }
    serde_json::from_slice(response.body())
        .map_err(|_| Error::serialization("invalid part listing"))
}

/// Metadata identifying an unfinished file.
pub type UnfinishedFile = super::VersionMarker;

async fn unfinished_page(
    client: &crate::Client,
    request: serde_json::Value,
) -> Result<serde_json::Value, Error> {
    let response = client
        .send_api(
            "b2_list_unfinished_large_files",
            Bytes::from(request.to_string()),
        )
        .await?;
    if !response.status().is_success() {
        return Err(Error::from_api_response(&response));
    }
    serde_json::from_slice(response.body())
        .map_err(|_| Error::serialization("invalid unfinished upload listing"))
}

impl FilesClient {
    /// List uploaded parts of an unfinished large file.
    ///
    /// ```no_run
    /// # async fn example(client: &b2_sdk::Client, id: &b2_sdk::types::FileId) -> Result<(), b2_sdk::Error> {
    /// use b2_sdk::files::ListPartsOptions;
    /// use futures_util::TryStreamExt;
    /// let parts: Vec<_> = client.files().list_parts(id, Some(ListPartsOptions::default()))?.try_collect().await?;
    /// # Ok(()) }
    /// ```
    pub fn list_parts(
        &self,
        id: &FileId,
        options: Option<ListPartsOptions>,
    ) -> Result<impl futures_util::Stream<Item = Result<Part, Error>> + Send + 'static, Error> {
        let options = options.unwrap_or_default();
        let size = options.page_size.unwrap_or(100);
        if !(1..=1000).contains(&size) {
            return Err(Error::invalid_config(
                "part page size must be between 1 and 1000",
            ));
        }
        let state = (
            self.client.clone(),
            id.clone(),
            1_u64,
            std::collections::HashSet::<u64>::new(),
        );
        Ok(crate::listing::paginate(
            state,
            move |(client, id, cursor, mut seen)| async move {
                let mut page = parts_page(&client, serde_json::json!({"fileId": id, "startPartNumber": cursor, "maxPartCount": size})).await?;
                let parts = serde_json::from_value::<Vec<Part>>(
                    page.get_mut("parts")
                        .map(std::mem::take)
                        .ok_or_else(|| Error::serialization("part listing missing parts"))?,
                )
                .map_err(|_| Error::serialization("invalid part listing"))?;
                let next = match page.get("nextPartNumber") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(value) => match value.as_u64() {
                        Some(0) => None,
                        Some(n) if n > cursor && n <= 10_000 => Some(n),
                        _ => return Err(Error::serialization("invalid part listing cursor")),
                    },
                };
                crate::listing::check_cursor(&mut seen, next, "part listing cursor repeated")?;
                let done = next.is_none();
                Ok((
                    (client, id, next.unwrap_or(cursor), seen),
                    parts.into(),
                    done,
                ))
            },
        ))
    }

    /// List unfinished uploads, lazily fetching pages from B2.
    ///
    /// ```no_run
    /// # async fn example(client: &b2_sdk::Client, bucket: &b2_sdk::types::BucketId) -> Result<(), b2_sdk::Error> {
    /// use b2_sdk::files::ListUnfinishedOptions;
    /// use futures_util::TryStreamExt;
    /// let unfinished: Vec<_> = client.files().list_unfinished_large_files(bucket, Some(ListUnfinishedOptions::default()))?.try_collect().await?;
    /// # Ok(()) }
    /// ```
    pub fn list_unfinished_large_files(
        &self,
        bucket: &BucketId,
        options: Option<ListUnfinishedOptions>,
    ) -> Result<
        impl futures_util::Stream<Item = Result<UnfinishedFile, Error>> + Send + 'static,
        Error,
    > {
        let options = options.unwrap_or_default();
        let size = options.page_size.unwrap_or(100);
        if !(1..=100).contains(&size) {
            return Err(Error::invalid_config(
                "unfinished file page size must be between 1 and 100",
            ));
        }
        let state = (
            self.client.clone(),
            bucket.clone(),
            options,
            None::<String>,
            std::collections::HashSet::<String>::new(),
        );
        Ok(crate::listing::paginate(
            state,
            move |(client, bucket, options, cursor, mut seen)| async move {
                let mut request = serde_json::json!({"bucketId": bucket, "maxFileCount": size});
                if let Some(prefix) = &options.prefix {
                    request["namePrefix"] = prefix.as_str().into();
                }
                if let Some(cursor) = &cursor {
                    request["startFileId"] = cursor.as_str().into();
                }
                let mut page = unfinished_page(&client, request).await?;
                let entries = serde_json::from_value::<Vec<UnfinishedFile>>(
                    page.get_mut("files").map(std::mem::take).ok_or_else(|| {
                        Error::serialization("unfinished upload listing missing files")
                    })?,
                )
                .map_err(|_| Error::serialization("invalid unfinished upload listing"))?;
                let next = match page.get("nextFileId") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(serde_json::Value::String(value)) if value.is_empty() => None,
                    Some(serde_json::Value::String(value)) => Some(value.clone()),
                    _ => return Err(Error::serialization("invalid unfinished upload cursor")),
                };
                crate::listing::check_cursor(
                    &mut seen,
                    next.clone(),
                    "unfinished upload listing cursor repeated",
                )?;
                let done = next.is_none();
                Ok(((client, bucket, options, next, seen), entries.into(), done))
            },
        ))
    }

    /// Cancel an unfinished large file and remove its uploaded parts.
    ///
    /// An upload error may supply an ID when automatic cleanup failed:
    /// ```no_run
    /// # async fn example(client: &b2_sdk::Client, error: &b2_sdk::Error) -> Result<(), b2_sdk::Error> {
    /// if let Some(id) = error.orphaned_file_id() {
    ///     client.files().cancel_large_file(id).await?;
    /// }
    /// # Ok(()) }
    /// ```
    pub async fn cancel_large_file(&self, id: &FileId) -> Result<(), Error> {
        let response = cancel_large_file(&self.client, id).await?;
        if !response.status().is_success() {
            return Err(Error::from_api_response(&response));
        }
        Ok(())
    }

    pub(super) async fn upload_large<B: UploadBody>(
        &self,
        bucket: &BucketId,
        name: &str,
        body: &B,
        mut options: UploadOptions,
        length: u64,
    ) -> Result<UploadResult, Error> {
        let part_size = options
            .part_size
            .unwrap_or_else(|| self.client.recommended_part_size());
        let part_size_bytes = checked_part_size(part_size)?;
        validate_large_layout(length, part_size)?;
        if options
            .file_info
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case("large_file_sha1"))
        {
            return Err(Error::invalid_config("large_file_sha1 is set by the SDK"));
        }
        let mut existing = None;
        if options.resume {
            let matches = self.find_unfinished_for_resume(bucket, name).await?;
            if matches.len() > 1 {
                let ids = matches
                    .iter()
                    .map(|file| {
                        file.get("fileId")
                            .and_then(serde_json::Value::as_str)
                            .ok_or_else(|| {
                                Error::serialization("unfinished upload missing file ID")
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                return Err(Error::invalid_config(format!(
                    "multiple unfinished uploads have this name: {}",
                    ids.join(", ")
                )));
            }
            if let Some(unfinished) = matches.first() {
                if !body.replayable() {
                    return Err(Error::invalid_config(
                        "resuming an unfinished upload requires a replayable source",
                    ));
                }
                let id = unfinished
                    .get("fileId")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| Error::serialization("unfinished upload missing file ID"))?;
                let encryption = unfinished.get("serverSideEncryption").ok_or_else(|| {
                    Error::invalid_config("unfinished upload encryption cannot be verified")
                })?;
                let mode = encryption.get("mode").and_then(serde_json::Value::as_str);
                let algorithm = encryption
                    .get("algorithm")
                    .and_then(serde_json::Value::as_str);
                if options.sse_b2 && (mode != Some("SSE-B2") || algorithm != Some("AES256")) {
                    return Err(Error::invalid_config(
                        "unfinished upload encryption does not match",
                    ));
                }
                match &options.customer_key {
                    Some(key) => {
                        if mode != Some("SSE-C")
                            || algorithm != Some("AES256")
                            || key.key_id().is_none()
                        {
                            return Err(Error::invalid_config(
                                "unfinished upload encryption does not match",
                            ));
                        }
                        if let Some(reported) =
                            encryption.get("customerKeyMd5").filter(|v| !v.is_null())
                        {
                            let reported = reported.as_str().ok_or_else(|| {
                                Error::serialization("invalid unfinished encryption metadata")
                            })?;
                            let headers = key.headers()?;
                            let expected = headers
                                .get("x-bz-server-side-encryption-customer-key-md5")
                                .and_then(|v| v.to_str().ok())
                                .ok_or_else(|| Error::invalid_config("invalid SSE-C checksum"))?;
                            if reported != expected {
                                return Err(Error::invalid_config(
                                    "unfinished upload encryption does not match",
                                ));
                            }
                        }
                    }
                    None if (mode == Some("SSE-B2") && algorithm == Some("AES256"))
                        || (encryption.get("mode").is_some()
                            && matches!(
                                Encryption::deserialize(encryption),
                                Ok(Encryption::None)
                            )) => {}
                    None => {
                        return Err(Error::invalid_config(
                            "unfinished upload encryption cannot be verified",
                        ));
                    }
                }
                // Live B2 returned 404 not_found for an unfinished ID in b2_get_file_info
                // (2026-12-04, SDK rev 0bafefe, demo live run; issue #89).
                // The matched listing entry supplies the metadata for resume.
                if options.content_type_explicit
                    && options.content_type != "b2/x-auto"
                    && unfinished
                        .get("contentType")
                        .and_then(serde_json::Value::as_str)
                        != Some(options.content_type.as_str())
                {
                    return Err(Error::invalid_config(
                        "unfinished upload content type does not match",
                    ));
                }
                if let Some((mode, millis)) = options.retention_wire()? {
                    let envelope = unfinished.get("fileRetention").ok_or_else(|| {
                        Error::invalid_config("unfinished retention is unavailable")
                    })?;
                    let value = envelope.get("value");
                    if envelope
                        .get("isClientAuthorizedToRead")
                        .and_then(serde_json::Value::as_bool)
                        != Some(true)
                        || value
                            .and_then(|v| v.get("mode"))
                            .and_then(serde_json::Value::as_str)
                            != Some(mode)
                        || value
                            .and_then(|v| v.get("retainUntilTimestamp"))
                            .and_then(serde_json::Value::as_i64)
                            != Some(millis)
                    {
                        return Err(Error::invalid_config("unfinished retention does not match"));
                    }
                }
                if let Some(hold) = &options.legal_hold {
                    let envelope = unfinished.get("legalHold").ok_or_else(|| {
                        Error::invalid_config("unfinished legal hold is unavailable")
                    })?;
                    if envelope
                        .get("isClientAuthorizedToRead")
                        .and_then(serde_json::Value::as_bool)
                        != Some(true)
                        || envelope.get("value").and_then(serde_json::Value::as_str)
                            != Some(hold.as_str())
                    {
                        return Err(Error::invalid_config(
                            "unfinished legal hold does not match",
                        ));
                    }
                }
                let stored = unfinished
                    .get("fileInfo")
                    .and_then(serde_json::Value::as_object)
                    .ok_or_else(|| Error::serialization("unfinished upload file info missing"))?;
                let mut info_names = std::collections::HashSet::new();
                for name in stored.keys() {
                    if !info_names.insert(name.to_ascii_lowercase()) {
                        return Err(Error::invalid_config(
                            "unfinished upload has ambiguous file information names",
                        ));
                    }
                }
                if let Some(key) = &options.customer_key {
                    let id = key
                        .key_id()
                        .ok_or_else(|| Error::invalid_config("SSE-C resume requires a key ID"))?;
                    if stored
                        .iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case("sse_c_key_id"))
                        .and_then(|(_, value)| value.as_str())
                        != Some(id)
                    {
                        return Err(Error::invalid_config(
                            "unfinished upload key ID does not match",
                        ));
                    }
                }
                let requested: std::collections::BTreeMap<_, _> = options
                    .file_info
                    .iter()
                    .filter(|(k, _)| {
                        options.customer_key.is_none() || !k.eq_ignore_ascii_case("sse_c_key_id")
                    })
                    .map(|(k, v)| (k.to_ascii_lowercase(), v.as_str()))
                    .collect();
                let actual: std::collections::BTreeMap<_, _> = stored
                    .iter()
                    .filter(|(k, _)| {
                        !k.eq_ignore_ascii_case("large_file_sha1")
                            && (options.customer_key.is_none()
                                || !k.eq_ignore_ascii_case("sse_c_key_id"))
                    })
                    .map(|(k, v)| {
                        v.as_str()
                            .map(|v| (k.to_ascii_lowercase(), v))
                            .ok_or_else(|| Error::serialization("invalid unfinished file info"))
                    })
                    .collect::<Result<_, _>>()?;
                if requested != actual {
                    return Err(Error::invalid_config(
                        "unfinished upload file info does not match",
                    ));
                }
                let (parts, verified_digest) = self
                    .verify_resume_parts(id, body, length, part_size)
                    .await?;
                let file_id = FileId::new(id)
                    .map_err(|_| Error::serialization("invalid unfinished file ID"))?;
                let stored_digest = stored
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("large_file_sha1"))
                    .map(|(_, v)| {
                        v.as_str().map(str::to_owned).ok_or_else(|| {
                            Error::serialization("invalid unfinished upload checksum")
                        })
                    })
                    .transpose()?;
                existing = Some((file_id, parts, stored_digest, verified_digest));
            }
        }
        let digest = match options
            .whole_file_sha1
            .or_else(|| body.checksum())
            .or_else(|| existing.as_ref().map(|(_, _, _, digest)| *digest))
        {
            Some(digest) => Some(digest),
            None if body.replayable() => {
                Some(hash_source(body, Some(length), LARGE_FILE_LIMIT_BYTES).await?)
            }
            None => None,
        };
        if let (Some((_, _, _, verified)), Some(digest)) = (&existing, digest)
            && *verified != digest
        {
            return Err(Error::checksum_mismatch(
                "upload source checksum did not match",
            ));
        }
        if let (Some((_, _, Some(stored), _)), Some(digest)) = (&existing, digest)
            && !stored.eq_ignore_ascii_case(&digest.to_string())
        {
            return Err(Error::checksum_mismatch(
                "unfinished upload whole-file checksum does not match",
            ));
        }
        if let Some(digest) = digest
            && existing.is_none()
        {
            if options.file_info.len() >= 10 {
                return Err(Error::invalid_config(
                    "large upload needs one file information slot for SHA-1",
                ));
            }
            options
                .file_info
                .push(("large_file_sha1".into(), digest.to_string()));
        }
        let mut start_completion = None;
        let (id, secure_headers) = if let Some((id, _, _, _)) = &existing {
            (
                id.clone(),
                options
                    .customer_key
                    .as_ref()
                    .map(|key| key.headers())
                    .transpose()?,
            )
        } else {
            if options
                .cancel_signal
                .as_ref()
                .is_some_and(|signal| *signal.borrow())
            {
                return Err(Error::new(
                    crate::ErrorKind::Cancelled,
                    "sync cancelled before multipart start",
                ));
            }
            let completion = options
                .cleanup_tracker
                .as_ref()
                .map(|tracker| tracker.start());
            let started = if let Some(signal) = options.cancel_signal.clone() {
                let mut request = Box::pin(self.start_large_file(bucket, name, &options));
                tokio::select! {
                    biased;
                    result = &mut request => result,
                    _ = wait_for_cancel(signal) => match tokio::time::timeout(std::time::Duration::from_secs(30), &mut request).await {
                        Ok(result) => result,
                        Err(_) => Err(Error::new(crate::ErrorKind::Timeout, "multipart start timed out; its outcome is unknown")),
                    },
                }
            } else {
                self.start_large_file(bucket, name, &options).await
            };
            let start_outcome_unknown = started.is_err();
            let validated = match started {
                Ok(start) => self.validate_large_file_start(start, &options).await,
                Err(error) => Err(error),
            };
            match validated {
                Ok(value) => {
                    start_completion = completion;
                    value
                }
                Err(error) => {
                    if let Some(completion) = completion {
                        completion
                            .complete(start_outcome_unknown || error.orphaned_file_id().is_some());
                    }
                    // Keep the failed cleanup visible in sync's per-file failures.
                    if error.orphaned_file_id().is_none()
                        && options
                            .cancel_signal
                            .as_ref()
                            .is_some_and(|signal| *signal.borrow())
                    {
                        return Err(Error::new(
                            crate::ErrorKind::Cancelled,
                            "sync cancelled; multipart start outcome is unknown",
                        ));
                    }
                    return Err(error);
                }
            }
        };
        // A fresh single-pass upload cannot be resumed after its source fails.
        let fresh_single_pass = options.resume && existing.is_none() && !body.replayable();
        let cancel_on_failure = !options.resume || fresh_single_pass;
        let mut guard = CancelOnDrop {
            client: self.client.clone(),
            id: cancel_on_failure.then(|| id.clone()),
            runtime: tokio::runtime::Handle::try_current().ok(),
            tasks: Some(tokio::task::JoinSet::new()),
            cleanup_tracker: options.cleanup_tracker.clone(),
        };
        if let Some(completion) = start_completion {
            completion.complete(false);
        }
        if options
            .cancel_signal
            .as_ref()
            .is_some_and(|signal| *signal.borrow())
        {
            let mut cleanup_failed = false;
            if cancel_on_failure {
                let completion = options
                    .cleanup_tracker
                    .as_ref()
                    .map(|tracker| tracker.start());
                cleanup_failed = guard.cancel().await;
                if let Some(completion) = completion {
                    completion.complete(cleanup_failed);
                }
            }
            let error = Error::new(
                crate::ErrorKind::Cancelled,
                "sync cancelled during multipart start",
            );
            return Err(if cleanup_failed {
                error.with_orphaned_upload(&id)
            } else {
                error
            });
        }
        let result = self
            .send_large_parts(
                &id,
                body,
                PartUploadSettings {
                    length,
                    part_size: part_size_bytes,
                    concurrency: options.concurrency,
                    expected_digest: digest,
                    secure_headers: secure_headers.as_ref(),
                    reused_parts: existing.as_ref().map(|(_, parts, _, _)| parts),
                    progress: options
                        .progress_meter
                        .as_ref()
                        .map(crate::progress::Meter::reporter),
                },
                guard.tasks.as_mut().expect("multipart task set exists"),
            )
            .await;
        let result = match result {
            Ok((hashes, streamed_digest)) => {
                self.finish_large(
                    &id,
                    hashes,
                    FinishIdentity {
                        length,
                        digest: Some(streamed_digest),
                        started_here: existing.is_none(),
                    },
                    &mut guard.id,
                )
                .await
            }
            Err(error) => Err(error),
        };
        if result.is_err() {
            let result = if guard.cancel().await {
                result.map_err(|error| error.with_orphaned_upload(&id))
            } else {
                result
            };
            return result
                .map(|(version, _)| UploadResult::new(version, UploadVerification::Unavailable));
        }
        guard.id = None;
        let recorded_at_start = existing.is_none() && digest.is_some();
        result.map(|(version, evidence_verified)| {
            let service_digest =
                matches!(version.content_sha1, crate::types::ContentSha1::Digest(_));
            UploadResult::new(
                version,
                if evidence_verified && (recorded_at_start || service_digest) {
                    UploadVerification::Verified
                } else {
                    UploadVerification::Unavailable
                },
            )
        })
    }

    async fn verify_resume_parts<B: UploadBody>(
        &self,
        file_id: &str,
        body: &B,
        length: u64,
        part_size: u64,
    ) -> Result<(ExistingParts, Sha1Digest), Error> {
        let part_count = validate_large_layout(length, part_size)?;
        let mut parts = std::collections::BTreeMap::new();
        let mut cursor = 1_u64;
        let mut seen_cursors = std::collections::HashSet::new();
        loop {
            if !seen_cursors.insert(cursor) {
                return Err(Error::serialization("part listing cursor repeated"));
            }
            let request =
                serde_json::json!({"fileId":file_id,"startPartNumber":cursor,"maxPartCount":1000});
            let page = parts_page(&self.client, request).await?;
            let values = page
                .get("parts")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| Error::serialization("part listing missing parts"))?;
            for part in values {
                let number = part
                    .get("partNumber")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(|| Error::serialization("part number missing"))?;
                if number == 0 || number > part_count {
                    return Err(Error::invalid_config(
                        "unfinished upload has a part beyond the source layout",
                    ));
                }
                let size = part
                    .get("contentLength")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(|| Error::serialization("part length missing"))?;
                let digest = part
                    .get("contentSha1")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| Error::serialization("part checksum missing"))?;
                if parts.insert(number, (size, digest.to_owned())).is_some() {
                    return Err(Error::serialization("duplicate part number"));
                }
            }
            cursor = match page.get("nextPartNumber") {
                None | Some(serde_json::Value::Null) => break,
                Some(value) => match value.as_u64() {
                    Some(0) => break,
                    Some(value) if value > cursor => value,
                    _ => return Err(Error::serialization("invalid part listing cursor")),
                },
            };
        }
        let mut source = body
            .open()
            .await
            .map_err(|e| Error::stream_io("opening upload body failed").with_source(Box::new(e)))?;
        let mut part_number = 1_u64;
        let mut in_part = 0_u64;
        let mut total = 0_u64;
        let mut hasher = Sha1::new();
        let mut whole_hash = Sha1::new();
        while let Some(chunk) = source.next().await {
            let chunk = chunk.map_err(|e| {
                Error::stream_io("reading upload body failed").with_source(Box::new(e))
            })?;
            let mut offset = 0_usize;
            while offset < chunk.len() {
                if total >= length {
                    return Err(Error::stream_io("upload body exceeds declared length"));
                }
                let expected = (length - (part_number - 1) * part_size).min(part_size);
                let take = (expected - in_part).min((chunk.len() - offset) as u64) as usize;
                hasher.update(&chunk[offset..offset + take]);
                whole_hash.update(&chunk[offset..offset + take]);
                offset += take;
                total += take as u64;
                in_part += take as u64;
                if in_part == expected {
                    let digest = Sha1Digest(hasher.finalize_reset().into()).to_string();
                    if let Some((stored_length, stored_digest)) = parts.get(&part_number)
                        && (*stored_length != expected || *stored_digest != digest)
                    {
                        return Err(Error::checksum_mismatch(
                            "unfinished upload part does not match source",
                        ));
                    }
                    part_number += 1;
                    in_part = 0;
                }
            }
        }
        if total != length {
            return Err(Error::stream_io("upload body shorter than declared length"));
        }
        Ok((parts, Sha1Digest(whole_hash.finalize().into())))
    }

    async fn find_unfinished_for_resume(
        &self,
        bucket: &BucketId,
        name: &str,
    ) -> Result<Vec<serde_json::Value>, Error> {
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        let mut matching = Vec::new();
        loop {
            let mut request =
                serde_json::json!({"bucketId":bucket,"namePrefix":name,"maxFileCount":100});
            if let Some(cursor) = &cursor {
                request["startFileId"] = serde_json::json!(cursor);
            }
            let page = unfinished_page(&self.client, request).await?;
            let files = page
                .get("files")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| Error::serialization("unfinished upload listing missing files"))?;
            matching.extend(
                files
                    .iter()
                    .filter(|file| {
                        file.get("fileName").and_then(serde_json::Value::as_str) == Some(name)
                    })
                    .cloned(),
            );
            cursor = match page.get("nextFileId") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::String(value)) if value.is_empty() => None,
                Some(serde_json::Value::String(value)) => Some(value.clone()),
                _ => return Err(Error::serialization("invalid unfinished upload cursor")),
            };
            let Some(next) = &cursor else { break };
            if !seen.insert(next.clone()) {
                return Err(Error::serialization("unfinished upload cursor repeated"));
            }
        }
        Ok(matching)
    }

    pub(super) async fn start_large_file(
        &self,
        bucket: &BucketId,
        name: &str,
        options: &UploadOptions,
    ) -> Result<LargeFileStart, Error> {
        let encoded = crate::codec::encode_file_name(name)
            .map_err(|_| Error::invalid_config("invalid file name"))?;
        options.headers(&encoded)?;
        let info: std::collections::BTreeMap<_, _> = options.file_info.iter().cloned().collect();
        let mut start = serde_json::json!({"bucketId":bucket,"fileName":name,"contentType":options.content_type,"fileInfo":info});
        if let Some((mode, millis)) = options.retention_wire()? {
            start["fileRetention"] =
                serde_json::json!({"mode":mode, "retainUntilTimestamp":millis});
        }
        if let Some(hold) = &options.legal_hold {
            start["legalHold"] = serde_json::json!(hold.as_str());
        }
        if options.sse_b2 {
            start["serverSideEncryption"] =
                serde_json::json!({"mode":"SSE-B2", "algorithm":"AES256"});
        }
        let secure_headers = if let Some(key) = &options.customer_key {
            let headers = key.headers()?;
            let get = |name| {
                headers
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| Error::invalid_config("invalid SSE-C header"))
            };
            start["serverSideEncryption"] = serde_json::json!({"mode":"SSE-C", "algorithm":"AES256", "customerKey":get("x-bz-server-side-encryption-customer-key")?, "customerKeyMd5":get("x-bz-server-side-encryption-customer-key-md5")?});
            Some(headers)
        } else {
            None
        };
        let response = self
            .client
            .send_api("b2_start_large_file", Bytes::from(start.to_string()))
            .await
            .map_err(|e| {
                self.client
                    .upload_operation_error(e, secure_headers.as_ref())
            })?;
        if !response.status().is_success() {
            return Err(self.client.upload_response_error(
                &response,
                &[],
                secure_headers.as_ref(),
                false,
            ));
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct StartedFile {
            file_id: FileId,
            bucket_id: BucketId,
            file_name: String,
        }

        let invalid = || Error::serialization("invalid start large file response");
        let body = response.body();
        // Require named fields. Serde also accepts positional arrays for structs.
        if body.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
            return Err(invalid());
        }
        let started: StartedFile = serde_json::from_slice(body).map_err(|_| invalid())?;
        if started.bucket_id != *bucket || started.file_name != name {
            // A mismatched ID must not be used even for cleanup.
            return Err(Error::serialization(
                "start large file destination mismatch",
            ));
        }
        let file_id = started.file_id;
        let metadata_check = serde_json::from_slice::<FileVersion>(body)
            .map(|_| ())
            .map_err(|_| invalid());
        Ok(LargeFileStart {
            file_id,
            secure_headers,
            metadata_check,
        })
    }

    /// Give cleanup its own deadline after the caller's wait for a start response ends.
    pub(super) async fn validate_large_file_start(
        &self,
        start: LargeFileStart,
        options: &UploadOptions,
    ) -> Result<(FileId, Option<http::HeaderMap>), Error> {
        let LargeFileStart {
            file_id,
            secure_headers,
            metadata_check,
        } = start;
        if let Err(error) = metadata_check {
            // Keep cleanup armed if the caller drops the future while cancellation is in flight.
            let mut guard = CancelOnDrop {
                client: self.client.clone(),
                id: Some(file_id.clone()),
                runtime: tokio::runtime::Handle::try_current().ok(),
                tasks: None,
                cleanup_tracker: options.cleanup_tracker.clone(),
            };
            return Err(if guard.cancel().await {
                error.with_orphaned_upload(&file_id)
            } else {
                error
            });
        }
        Ok((file_id, secure_headers))
    }

    async fn send_large_parts<B: UploadBody>(
        &self,
        id: &FileId,
        body: &B,
        settings: PartUploadSettings<'_>,
        tasks: &mut tokio::task::JoinSet<Result<(), Error>>,
    ) -> Result<(Vec<String>, Sha1Digest), Error> {
        let PartUploadSettings {
            length,
            part_size,
            concurrency,
            expected_digest,
            secure_headers,
            reused_parts,
            progress,
        } = settings;
        let replay_source = body.range_source().or_else(|| {
            body.reopen()
                .map(|source| Arc::new(LegacyRangeSource(source)) as Arc<dyn ReplayableSource>)
        });
        let concurrency = if replay_source.is_some() {
            concurrency
        } else {
            1
        };
        let mut source = body
            .open()
            .await
            .map_err(|e| Error::stream_io("opening upload body failed").with_source(Box::new(e)))?;
        let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(concurrency));
        let result: Result<(Vec<String>, Sha1Digest), Error> = async {
            let mut reader = PartChunkReader::default();
            let mut remaining = length;
            let mut hashes = Vec::new();
            let mut whole_hash = Sha1::new();
            while remaining > 0 {
                while tasks.len() >= concurrency {
                    check_part_task(tasks.join_next().await.expect("task set is nonempty"))?;
                }
                // Hold the permit from before the read through all retries of this part.
                let permit = semaphore
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(|_| Error::stream_io("multipart scheduler stopped"))?;
                let expected = remaining.min(part_size as u64) as usize;
                let mut part = replay_source.is_none().then(BytesMut::new);
                let mut part_hash = Sha1::new();
                let mut read = 0;
                while read < expected {
                    let chunk = reader
                        .next(
                            &mut source,
                            expected - read,
                            replay_source.is_none(),
                            Some(tasks),
                        )
                        .await?
                        .ok_or_else(|| {
                            Error::stream_io("upload body shorter than declared length")
                        })?;
                    part_hash.update(&chunk);
                    whole_hash.update(&chunk);
                    if let Some(part) = &mut part {
                        if part.capacity() == 0 {
                            *part = BytesMut::with_capacity(expected);
                        }
                        part.extend_from_slice(&chunk);
                    }
                    read += chunk.len();
                }
                let digest = Sha1Digest(part_hash.finalize().into()).to_string();
                let number = hashes.len() as u32 + 1;
                hashes.push(digest.clone());
                if let Some((stored_length, stored_digest)) =
                    reused_parts.and_then(|parts| parts.get(&(number as u64)))
                {
                    if *stored_length != expected as u64 || *stored_digest != digest {
                        return Err(Error::checksum_mismatch(
                            "upload source changed during resume",
                        ));
                    }
                    if let Some(progress) = &progress {
                        progress.add(expected as u64);
                    }
                    remaining -= expected as u64;
                    drop(permit);
                    continue;
                }
                let client = self.clone();
                let file_id = id.clone();
                let headers = secure_headers.cloned();
                let progress = progress.clone();
                let payload = match (&replay_source, part) {
                    (Some(source), _) => PartPayload::Replayable {
                        source: source.clone(),
                        offset: length - remaining,
                        length: expected,
                    },
                    (None, Some(part)) => PartPayload::Buffered(part.freeze()),
                    (None, None) => unreachable!("single-pass part has a buffer"),
                };
                tasks.spawn(async move {
                    let _permit = permit;
                    client
                        .send_large_part(
                            &file_id,
                            number,
                            payload,
                            &digest,
                            headers.as_ref(),
                            progress,
                        )
                        .await
                });
                remaining -= expected as u64;
            }
            if reader
                .next(&mut source, 1, replay_source.is_none(), Some(tasks))
                .await?
                .is_some()
            {
                return Err(Error::stream_io("upload body exceeds declared length"));
            }
            let digest = Sha1Digest(whole_hash.finalize().into());
            if expected_digest.is_some_and(|expected| digest != expected) {
                return Err(Error::checksum_mismatch(
                    "upload source changed or checksum did not match",
                ));
            }
            while let Some(joined) = tasks.join_next().await {
                check_part_task(joined)?;
            }
            Ok((hashes, digest))
        }
        .await;
        if result.is_err() {
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
        }
        result
    }

    // The boolean records whether finish evidence supports whole-file verification.
    pub(super) async fn finish_large(
        &self,
        id: &FileId,
        hashes: Vec<String>,
        identity: FinishIdentity,
        cleanup_id: &mut Option<FileId>,
    ) -> Result<(FileVersion, bool), Error> {
        let finish = serde_json::json!({"fileId":id,"partSha1Array":hashes}).to_string();
        let (policy, sleeper, seed) = self.client.upload_retry_settings();
        // Once finish is in flight, dropping this future must not cancel a file
        // that may already be finished. Restore cleanup if the first finish was
        // rejected or the reconciliation lookup reports the file missing.
        let armed_cleanup = cleanup_id.take();
        let is_finished = |file: &FileVersion| {
            file.file_id == *id
                && matches!(file.action, crate::types::FileAction::Upload)
                && !matches!(file.content_sha1, crate::types::ContentSha1::HexDigitsAtEnd)
        };
        let get_info = || async {
            let payload = serde_json::json!({"fileId":id}).to_string();
            let response = self
                .client
                .send_api("b2_get_file_info", Bytes::from(payload))
                .await
                .map_err(|e| self.client.upload_operation_error(e, None))?;
            if !response.status().is_success() {
                return Err(self
                    .client
                    .upload_response_error(&response, &[], None, false));
            }
            let file: FileVersion = serde_json::from_slice(response.body())
                .map_err(|_| Error::serialization("invalid file info response"))?;
            // Start metadata is sufficient only for the writer that created this ID.
            // On a resumed ID it can survive another writer replacing the parts.
            let matches = is_finished(&file)
                && file.content_length == identity.length
                && identity
                    .digest
                    .is_some_and(|expected| match file.content_sha1 {
                        crate::types::ContentSha1::Digest(actual) => actual == expected,
                        crate::types::ContentSha1::None if identity.started_here => {
                            file.file_info.get("large_file_sha1").is_some_and(|stored| {
                                stored.eq_ignore_ascii_case(&expected.to_string())
                            })
                        }
                        _ => false,
                    });
            let verified = matches!(file.content_sha1, crate::types::ContentSha1::Digest(_));
            Ok(matches.then_some((file, verified)))
        };
        let result = crate::retry::run_finish_with_outcome(
            policy,
            sleeper,
            seed,
            |_| async {
                let response = self
                    .client
                    .send_api("b2_finish_large_file", Bytes::from(finish.clone()))
                    .await
                    .map_err(|e| self.client.upload_operation_error(e, None))?;
                if !response.status().is_success() {
                    return Err(self
                        .client
                        .upload_response_error(&response, &[], None, false));
                }
                // A 2xx acknowledges finish even when its metadata is unusable.
                Ok(serde_json::from_slice(response.body())
                    .ok()
                    .filter(is_finished)
                    .map(|file| (file, true)))
            },
            || async { Ok(get_info().await?.map(Some)) },
        )
        .await;
        match result {
            Ok(Some((file, verified))) => {
                if file.content_length != identity.length {
                    return Err(Error::checksum_mismatch(
                        "finished file length does not match",
                    ));
                }
                if let (Some(expected), crate::types::ContentSha1::Digest(actual)) =
                    (identity.digest, file.content_sha1)
                    && actual != expected
                {
                    return Err(Error::checksum_mismatch(
                        "finished file checksum does not match",
                    ));
                }
                Ok((file, verified && identity.digest.is_some()))
            }
            Ok(None) => {
                // B2 acknowledged finish. Only read the file back; even a failed lookup
                // cannot justify cancelling an upload that may have committed.
                get_info()
                    .await
                    .ok()
                    .flatten()
                    .ok_or_else(|| Error::serialization("invalid finish response"))
            }
            Err(crate::retry::FinishFailure::BeforeReconciliation(error)) => {
                *cleanup_id = armed_cleanup;
                Err(error)
            }
            Err(crate::retry::FinishFailure::LookupNotFound(error)) => {
                *cleanup_id = armed_cleanup;
                if cleanup_id.is_some() {
                    Err(error)
                } else {
                    Err(error.with_unfinished_upload(id))
                }
            }
            Err(crate::retry::FinishFailure::OutcomeUnknown(error)) => Err(error),
        }
    }

    pub(super) async fn upload_unknown<B: UploadBody>(
        &self,
        bucket: &BucketId,
        name: &str,
        body: &B,
        options: UploadOptions,
    ) -> Result<UploadResult, Error> {
        self.upload_unknown_with_limit(bucket, name, body, options, 10_000, LARGE_FILE_LIMIT_BYTES)
            .await
    }

    async fn upload_unknown_with_limit<B: UploadBody>(
        &self,
        bucket: &BucketId,
        name: &str,
        body: &B,
        mut options: UploadOptions,
        max_parts: usize,
        max_bytes: u64,
    ) -> Result<UploadResult, Error> {
        let part_size = checked_part_size(
            options
                .part_size
                .unwrap_or_else(|| self.client.recommended_part_size()),
        )?;
        let expected_digest = match options.whole_file_sha1.or_else(|| body.checksum()) {
            Some(digest) => Some(digest),
            None if body.replayable() => Some(hash_source(body, None, max_bytes).await?),
            None => None,
        };
        let mut stream = body
            .open()
            .await
            .map_err(|e| Error::stream_io("opening upload body failed").with_source(Box::new(e)))?;
        let mut reader = PartChunkReader::default();
        let (first, eof) = read_slab(&mut stream, &mut reader, part_size).await?;
        if eof {
            if expected_digest
                .is_some_and(|expected| Sha1Digest(Sha1::digest(&first).into()) != expected)
            {
                return Err(Error::checksum_mismatch(
                    "upload source checksum did not match",
                ));
            }
            return Box::pin(self.upload(bucket, name, first, options)).await;
        }
        // A full first slab requires one-byte lookahead to avoid creating a one-part large file.
        {
            match reader.next(&mut stream, 1, true, None).await? {
                None => {
                    if expected_digest
                        .is_some_and(|expected| Sha1Digest(Sha1::digest(&first).into()) != expected)
                    {
                        return Err(Error::checksum_mismatch(
                            "upload source checksum did not match",
                        ));
                    }
                    return Box::pin(self.upload(bucket, name, first, options)).await;
                }
                Some(bytes) => reader.pending = bytes,
            }
        }
        if options.resume {
            let matches = self.find_unfinished_for_resume(bucket, name).await?;
            if matches.len() > 1 {
                let ids = matches
                    .iter()
                    .map(|file| {
                        file.get("fileId")
                            .and_then(serde_json::Value::as_str)
                            .ok_or_else(|| {
                                Error::serialization("unfinished upload missing file ID")
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                return Err(Error::invalid_config(format!(
                    "multiple unfinished uploads have this name: {}",
                    ids.join(", ")
                )));
            }
            if !matches.is_empty() {
                return Err(Error::invalid_config(
                    "resuming an unfinished upload requires a known-length replayable source",
                ));
            }
        }
        if let Some(digest) = expected_digest {
            if options.file_info.len() >= 10
                || options
                    .file_info
                    .iter()
                    .any(|(key, _)| key.eq_ignore_ascii_case("large_file_sha1"))
            {
                return Err(Error::invalid_config(
                    "large upload needs one file information slot for SHA-1",
                ));
            }
            options
                .file_info
                .push(("large_file_sha1".into(), digest.to_string()));
        }
        let start = self.start_large_file(bucket, name, &options).await?;
        let (id, secure_headers) = self.validate_large_file_start(start, &options).await?;
        let mut guard = CancelOnDrop {
            client: self.client.clone(),
            // Unknown-length uploads cannot resume an existing file, so every start here is fresh.
            id: Some(id.clone()),
            runtime: tokio::runtime::Handle::try_current().ok(),
            tasks: Some(tokio::task::JoinSet::new()),
            cleanup_tracker: options.cleanup_tracker.clone(),
        };
        // A single-pass source keeps the current part for retry, so never read ahead
        // into another part while it is in flight.
        let concurrency = 1;
        let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(concurrency));
        let tasks = guard.tasks.as_mut().expect("multipart task set exists");
        let mut result = async {
            let mut hashes = Vec::new();
            let mut whole_hash = Sha1::new();
            let mut total = 0u64;
            let mut current = first;
            let mut current_ends_stream = false;
            loop {
                validate_unknown_part_count(hashes.len(), max_parts)?;
                total = total
                    .checked_add(current.len() as u64)
                    .ok_or_else(|| Error::invalid_config("unknown stream length overflow"))?;
                if total > max_bytes {
                    return Err(Error::invalid_config("unknown stream exceeds 10 TB"));
                }
                while tasks.len() >= concurrency {
                    check_part_task(tasks.join_next().await.expect("task set is nonempty"))?;
                }
                let permit = semaphore
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(|_| Error::stream_io("multipart scheduler stopped"))?;
                whole_hash.update(&current);
                let digest = Sha1Digest(Sha1::digest(&current).into()).to_string();
                let number = hashes.len() as u32 + 1;
                hashes.push(digest.clone());
                let client = self.clone();
                let file_id = id.clone();
                let headers = secure_headers.clone();
                let progress = options
                    .progress_meter
                    .as_ref()
                    .map(crate::progress::Meter::reporter);
                tasks.spawn(async move {
                    let _permit = permit;
                    client
                        .send_large_part(
                            &file_id,
                            number,
                            PartPayload::Buffered(current),
                            &digest,
                            headers.as_ref(),
                            progress,
                        )
                        .await
                });
                if current_ends_stream {
                    break;
                }
                while tasks.len() >= concurrency {
                    check_part_task(tasks.join_next().await.expect("task set is nonempty"))?;
                }
                let (next, eof) =
                    read_slab_active(&mut stream, &mut reader, part_size, tasks).await?;
                if next.is_empty() && eof {
                    break;
                }
                current = next;
                current_ends_stream = eof;
            }
            let digest = Sha1Digest(whole_hash.finalize().into());
            if expected_digest.is_some_and(|expected| digest != expected) {
                return Err(Error::checksum_mismatch(
                    "upload source checksum did not match",
                ));
            }
            while let Some(joined) = tasks.join_next().await {
                check_part_task(joined)?;
            }
            self.finish_large(
                &id,
                hashes,
                FinishIdentity {
                    length: total,
                    digest: Some(digest),
                    started_here: true,
                },
                &mut guard.id,
            )
            .await
        }
        .await;
        if result.is_err() {
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
            if guard.cancel().await {
                result = result.map_err(|error| error.with_orphaned_upload(&id));
            }
        }
        guard.id = None;
        result.map(|(version, evidence_verified)| {
            let service_digest =
                matches!(version.content_sha1, crate::types::ContentSha1::Digest(_));
            UploadResult::new(
                version,
                if evidence_verified && (expected_digest.is_some() || service_digest) {
                    UploadVerification::Verified
                } else {
                    UploadVerification::Unavailable
                },
            )
        })
    }

    async fn send_large_part(
        &self,
        id: &FileId,
        number: u32,
        payload: PartPayload,
        digest: &str,
        secure_headers: Option<&http::HeaderMap>,
        progress: Option<crate::progress::Reporter>,
    ) -> Result<(), Error> {
        let meter = progress.map(crate::progress::Meter::new);
        let (policy, sleeper, seed) = self.client.upload_retry_settings();
        crate::retry::run_upload(
            policy,
            sleeper,
            seed,
            || async {
                let payload = serde_json::json!({"fileId":id}).to_string();
                let response = self
                    .client
                    .send_api("b2_get_upload_part_url", Bytes::from(payload))
                    .await
                    .map_err(|e| self.client.upload_operation_error(e, secure_headers))?;
                if !response.status().is_success() {
                    return Err(self.client.upload_response_error(
                        &response,
                        &[],
                        secure_headers,
                        false,
                    ));
                }
                let value: serde_json::Value = serde_json::from_slice(response.body())
                    .map_err(|_| Error::serialization("invalid part endpoint response"))?;
                let url = value["uploadUrl"]
                    .as_str()
                    .ok_or_else(|| Error::serialization("missing part upload URL"))?
                    .to_owned();
                self.client.validate_upload_url(&url)?;
                let token = value["authorizationToken"]
                    .as_str()
                    .ok_or_else(|| Error::serialization("missing part upload token"))?
                    .to_owned();
                if value["fileId"].as_str() != Some(id.as_str()) {
                    return Err(Error::serialization(
                        "part upload endpoint file ID does not match",
                    ));
                }
                Ok(PartEndpoint {
                    url,
                    token: crate::Secret::new(token),
                })
            },
            |endpoint: PartEndpoint, _| {
                let payload = &payload;
                let meter = meter.clone();
                async move {
                    let mut token = HeaderValue::from_str(endpoint.token.expose())
                        .map_err(|_| Error::invalid_config("invalid part token"))?;
                    token.set_sensitive(true);
                    let consumed = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let stream_failure = Arc::new(std::sync::atomic::AtomicU8::new(0));
                    let read_error = Arc::new(std::sync::Mutex::new(None));
                    let (stream, content_length, sha1_header) = part_attempt_body(
                        payload,
                        digest,
                        meter,
                        consumed.clone(),
                        stream_failure.clone(),
                        read_error.clone(),
                    )
                    .await?;
                    let mut request = Request::post(&endpoint.url)
                        .header(header::AUTHORIZATION, token)
                        .header(header::CONTENT_LENGTH, content_length)
                        .header("x-bz-part-number", number)
                        .header(
                            "x-bz-content-sha1",
                            if sha1_header == "prehashed" {
                                digest
                            } else {
                                sha1_header
                            },
                        );
                    if let Some(headers) = secure_headers {
                        for (name, value) in headers {
                            request = request.header(name, value);
                        }
                    }
                    let response =
                        self.client
                            .execute_upload(request.body(stream).map_err(|_| {
                                Error::invalid_config("invalid part upload request")
                            })?)
                            .await;
                    match stream_failure.load(std::sync::atomic::Ordering::Acquire) {
                        2 => {
                            return Err(Error::checksum_mismatch(
                                "upload source changed during part retry",
                            ));
                        }
                        1 => {
                            let mut error = Error::stream_io("reading reopened upload body failed");
                            if let Some(source) =
                                read_error.lock().unwrap_or_else(|e| e.into_inner()).take()
                            {
                                error = error.with_source(Box::new(source));
                            }
                            return Err(error);
                        }
                        _ => {}
                    }
                    let response = response?;
                    if !response.status().is_success() {
                        return Err(self.client.upload_response_error(
                            &response,
                            &[endpoint.token.expose(), &endpoint.url],
                            secure_headers,
                            true,
                        ));
                    }
                    if !consumed.load(std::sync::atomic::Ordering::Acquire) {
                        return Err(Error::stream_io(
                            "part response arrived before the body was consumed",
                        ));
                    }
                    Ok(())
                }
            },
        )
        .await
    }
}

#[derive(Default)]
struct PartChunkReader {
    pending: Bytes,
    spill: Option<(tokio::fs::File, u64)>,
}

impl PartChunkReader {
    async fn next(
        &mut self,
        stream: &mut RequestBody,
        max: usize,
        spill_oversized: bool,
        mut tasks: Option<&mut tokio::task::JoinSet<Result<(), Error>>>,
    ) -> Result<Option<Bytes>, Error> {
        loop {
            if !self.pending.is_empty() {
                return Ok(Some(self.pending.split_to(max.min(self.pending.len()))));
            }
            if let Some((file, left)) = &mut self.spill {
                if *left == 0 {
                    self.spill = None;
                    continue;
                }
                let mut buffer = vec![0; max.min(64 * 1024).min((*left).min(64 * 1024) as usize)];
                let count = file.read(&mut buffer).await.map_err(spill_error)?;
                if count == 0 {
                    return Err(Error::stream_io("temporary upload spill ended early"));
                }
                buffer.truncate(count);
                *left -= count as u64;
                return Ok(Some(Bytes::from(buffer)));
            }
            let next = match tasks.as_deref_mut() {
                Some(tasks) => next_source_chunk(stream, tasks).await?,
                None => stream.next().await,
            };
            let chunk = match next {
                None => return Ok(None),
                Some(Err(error)) => {
                    return Err(
                        Error::stream_io("reading upload body failed").with_source(Box::new(error))
                    );
                }
                Some(Ok(chunk)) if chunk.is_empty() => continue,
                Some(Ok(chunk)) => chunk,
            };
            if chunk.len() <= max {
                return Ok(Some(chunk));
            }
            if !spill_oversized {
                self.pending = chunk;
                continue;
            }
            // Spool the entire chunk before constructing the part buffer. This
            // releases even a caller-owned oversized allocation before upload.
            let size = chunk.len() as u64;
            let std_file = tempfile::tempfile().map_err(spill_error)?;
            let mut file = tokio::fs::File::from_std(std_file);
            file.write_all(&chunk).await.map_err(spill_error)?;
            drop(chunk);
            file.seek(std::io::SeekFrom::Start(0))
                .await
                .map_err(spill_error)?;
            self.spill = Some((file, size));
        }
    }
}

fn spill_error(error: std::io::Error) -> Error {
    Error::stream_io("temporary upload spill failed").with_source(Box::new(error))
}

async fn read_slab(
    stream: &mut RequestBody,
    reader: &mut PartChunkReader,
    limit: usize,
) -> Result<(Bytes, bool), Error> {
    read_slab_inner(stream, reader, limit, None).await
}

async fn read_slab_active(
    stream: &mut RequestBody,
    reader: &mut PartChunkReader,
    limit: usize,
    tasks: &mut tokio::task::JoinSet<Result<(), Error>>,
) -> Result<(Bytes, bool), Error> {
    read_slab_inner(stream, reader, limit, Some(tasks)).await
}

async fn read_slab_inner(
    stream: &mut RequestBody,
    reader: &mut PartChunkReader,
    limit: usize,
    mut tasks: Option<&mut tokio::task::JoinSet<Result<(), Error>>>,
) -> Result<(Bytes, bool), Error> {
    let mut slab = Vec::new();
    let eof = loop {
        if slab.len() == limit {
            break false;
        }
        match reader
            .next(stream, limit - slab.len(), true, tasks.as_deref_mut())
            .await?
        {
            None => break true,
            Some(bytes) => {
                let needed = slab.len() + bytes.len();
                if needed > slab.capacity() {
                    let capacity = slab.capacity().saturating_mul(2).max(needed).min(limit);
                    slab.reserve_exact(capacity - slab.len());
                }
                slab.extend_from_slice(&bytes);
            }
        }
    };
    Ok((Bytes::from(slab), eof))
}

#[cfg(all(test, feature = "simulator"))]
#[path = "large_upload_start_cleanup_tests.rs"]
mod start_cleanup_tests;

#[cfg(test)]
#[path = "large_upload_size_tests.rs"]
mod size_tests;
