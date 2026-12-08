//! Internal sequential multipart implementation for known-length uploads.
use crate::error::Error;
use crate::files::FilesClient;
use crate::files::upload::{UploadBody, UploadOptions, UploadResult, UploadVerification};
use crate::retry::{self, CallClass};
use crate::transport::RequestBody;
use crate::types::{BucketId, Encryption, FileId, Sha1Digest, file::FileVersion};
use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;
use http::{HeaderValue, Request, header};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use std::time::Duration;

fn checked_part_size(size: u64, address_limit: u64) -> Result<usize, Error> {
    if size > address_limit {
        return Err(Error::invalid_config(
            "part size exceeds the platform address space",
        ));
    }
    usize::try_from(size)
        .map_err(|_| Error::invalid_config("part size exceeds the platform address space"))
}

fn validate_large_layout(length: u64, part_size: u64) -> Result<u64, Error> {
    if part_size == 0 {
        return Err(Error::invalid_config("part size must not be zero"));
    }
    if length > 10_000_000_000_000 {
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

async fn hash_source<B: UploadBody>(body: &B, length: Option<u64>) -> Result<Sha1Digest, Error> {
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
        if count > 10_000_000_000_000 {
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

async fn cancel_large_file(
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

impl FilesClient {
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
        let part_size_bytes = checked_part_size(part_size, usize::MAX as u64)?;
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
            None if body.replayable() => Some(hash_source(body, Some(length)).await?),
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
        let whole_file_verified = digest.is_some()
            && existing
                .as_ref()
                .is_none_or(|(_, _, stored, _)| stored.is_some());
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
            Ok(hashes) => {
                self.finish_large(
                    &id,
                    hashes,
                    FinishIdentity {
                        length,
                        digest,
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
        result.map(|(version, evidence_verified)| {
            UploadResult::new(
                version,
                if whole_file_verified && evidence_verified {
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
            let response = self
                .client
                .send_api("b2_list_parts", Bytes::from(request.to_string()))
                .await?;
            if !response.status().is_success() {
                return Err(Error::from_api_response(&response));
            }
            let page: serde_json::Value = serde_json::from_slice(response.body())
                .map_err(|_| Error::serialization("invalid part listing"))?;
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
            let response = self
                .client
                .send_api(
                    "b2_list_unfinished_large_files",
                    Bytes::from(request.to_string()),
                )
                .await?;
            if !response.status().is_success() {
                return Err(Error::from_api_response(&response));
            }
            let page: serde_json::Value = serde_json::from_slice(response.body())
                .map_err(|_| Error::serialization("invalid unfinished upload listing"))?;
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
        struct StartedFile {
            #[serde(rename = "fileId")]
            file_id: FileId,
        }

        let invalid = || Error::serialization("invalid start large file response");
        let body = response.body();
        // Require a named fileId. Serde also accepts positional arrays for structs.
        if body.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
            return Err(invalid());
        }
        let StartedFile { file_id } = serde_json::from_slice(body).map_err(|_| invalid())?;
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
    ) -> Result<Vec<String>, Error> {
        let PartUploadSettings {
            length,
            part_size,
            concurrency,
            expected_digest,
            secure_headers,
            reused_parts,
            progress,
        } = settings;
        let mut source = body
            .open()
            .await
            .map_err(|e| Error::stream_io("opening upload body failed").with_source(Box::new(e)))?;
        let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(concurrency));
        let result: Result<Vec<String>, Error> = async {
            let mut remainder = Bytes::new();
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
                let mut part = BytesMut::with_capacity(expected);
                while part.len() < expected {
                    if remainder.is_empty() {
                        remainder = match next_source_chunk(&mut source, tasks).await? {
                            Some(Ok(chunk)) => chunk,
                            Some(Err(e)) => {
                                return Err(Error::stream_io("reading upload body failed")
                                    .with_source(Box::new(e)));
                            }
                            None => {
                                return Err(Error::stream_io(
                                    "upload body shorter than declared length",
                                ));
                            }
                        };
                        if remainder.is_empty() {
                            continue;
                        }
                    }
                    let count = (expected - part.len()).min(remainder.len());
                    part.extend_from_slice(&remainder.split_to(count));
                }
                let part = part.freeze();
                whole_hash.update(&part);
                let digest = Sha1Digest(Sha1::digest(&part).into()).to_string();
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
                tasks.spawn(async move {
                    let _permit = permit;
                    client
                        .send_large_part(
                            &file_id,
                            number,
                            part,
                            &digest,
                            headers.as_ref(),
                            progress,
                        )
                        .await
                });
                remaining -= expected as u64;
            }
            if !remainder.is_empty() {
                return Err(Error::stream_io("upload body exceeds declared length"));
            }
            while let Some(chunk) = next_source_chunk(&mut source, tasks).await? {
                let chunk = chunk.map_err(|e| {
                    Error::stream_io("reading upload body failed").with_source(Box::new(e))
                })?;
                if !chunk.is_empty() {
                    return Err(Error::stream_io("upload body exceeds declared length"));
                }
            }
            if expected_digest
                .is_some_and(|expected| Sha1Digest(whole_hash.finalize().into()) != expected)
            {
                return Err(Error::checksum_mismatch(
                    "upload source changed or checksum did not match",
                ));
            }
            while let Some(joined) = tasks.join_next().await {
                check_part_task(joined)?;
            }
            Ok(hashes)
        }
        .await;
        if result.is_err() {
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
        }
        result
    }

    // The boolean records whether reconciliation established content identity with a service digest.
    // A normal successful finish retains the caller’s existing verification decision.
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
                serde_json::from_slice(response.body())
                    .map(|file| (file, true))
                    .map_err(|_| Error::serialization("invalid finish response"))
            },
            || async {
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
                let matches = file.file_id == *id
                    && matches!(file.action, crate::types::FileAction::Upload)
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
            },
        )
        .await;
        match result {
            Ok(file) => Ok(file),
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
        self.upload_unknown_with_limit(bucket, name, body, options, 10_000)
            .await
    }

    async fn upload_unknown_with_limit<B: UploadBody>(
        &self,
        bucket: &BucketId,
        name: &str,
        body: &B,
        mut options: UploadOptions,
        max_parts: usize,
    ) -> Result<UploadResult, Error> {
        let expected_digest = match options.whole_file_sha1.or_else(|| body.checksum()) {
            Some(digest) => Some(digest),
            None if body.replayable() => Some(hash_source(body, None).await?),
            None => None,
        };
        let part_size = checked_part_size(
            options
                .part_size
                .unwrap_or_else(|| self.client.recommended_part_size()),
            usize::MAX as u64,
        )?;
        let mut stream = body
            .open()
            .await
            .map_err(|e| Error::stream_io("opening upload body failed").with_source(Box::new(e)))?;
        let mut remainder = Bytes::new();
        let (first, eof) = read_slab(&mut stream, &mut remainder, part_size).await?;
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
        while remainder.is_empty() {
            match stream.next().await {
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
                Some(Ok(bytes)) => remainder = bytes,
                Some(Err(e)) => {
                    return Err(
                        Error::stream_io("reading upload body failed").with_source(Box::new(e))
                    );
                }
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
        let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(options.concurrency));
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
                if total > 10_000_000_000_000 {
                    return Err(Error::invalid_config("unknown stream exceeds 10 TB"));
                }
                while tasks.len() >= options.concurrency {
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
                            current,
                            &digest,
                            headers.as_ref(),
                            progress,
                        )
                        .await
                });
                if current_ends_stream {
                    break;
                }
                while tasks.len() >= options.concurrency {
                    check_part_task(tasks.join_next().await.expect("task set is nonempty"))?;
                }
                let (next, eof) =
                    read_slab_active(&mut stream, &mut remainder, part_size, tasks).await?;
                if next.is_empty() && eof {
                    break;
                }
                current = next;
                current_ends_stream = eof;
            }
            if expected_digest
                .is_some_and(|expected| Sha1Digest(whole_hash.finalize().into()) != expected)
            {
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
                    digest: expected_digest,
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
            UploadResult::new(
                version,
                if expected_digest.is_some() && evidence_verified {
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
        bytes: Bytes,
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
                Ok(PartEndpoint {
                    url,
                    token: crate::Secret::new(token),
                })
            },
            |endpoint: PartEndpoint, _| {
                let bytes = bytes.clone();
                let meter = meter.clone();
                async move {
                    let mut token = HeaderValue::from_str(endpoint.token.expose())
                        .map_err(|_| Error::invalid_config("invalid part token"))?;
                    token.set_sensitive(true);
                    let mut request = Request::post(&endpoint.url)
                        .header(header::AUTHORIZATION, token)
                        .header(header::CONTENT_LENGTH, bytes.len())
                        .header("x-bz-part-number", number)
                        .header("x-bz-content-sha1", digest);
                    if let Some(headers) = secure_headers {
                        for (name, value) in headers {
                            request = request.header(name, value);
                        }
                    }
                    let consumed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let body_consumed = consumed.clone();
                    let stream = Box::pin(futures_util::stream::once(async move {
                        body_consumed.store(true, std::sync::atomic::Ordering::Release);
                        if let Some(meter) = &meter {
                            meter.observe(bytes.len() as u64);
                        }
                        Ok(bytes)
                    })) as RequestBody;
                    let response =
                        self.client
                            .execute_upload(request.body(stream).map_err(|_| {
                                Error::invalid_config("invalid part upload request")
                            })?)
                            .await?;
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

async fn read_slab(
    stream: &mut RequestBody,
    remainder: &mut Bytes,
    limit: usize,
) -> Result<(Bytes, bool), Error> {
    let mut slab = BytesMut::new();
    while slab.len() < limit {
        if remainder.is_empty() {
            match stream.next().await {
                None => return Ok((slab.freeze(), true)),
                Some(Ok(bytes)) => *remainder = bytes,
                Some(Err(e)) => {
                    return Err(
                        Error::stream_io("reading upload body failed").with_source(Box::new(e))
                    );
                }
            }
            if remainder.is_empty() {
                continue;
            }
        }
        let count = (limit - slab.len()).min(remainder.len());
        slab.extend_from_slice(&remainder.split_to(count));
    }
    Ok((slab.freeze(), false))
}

async fn read_slab_active(
    stream: &mut RequestBody,
    remainder: &mut Bytes,
    limit: usize,
    tasks: &mut tokio::task::JoinSet<Result<(), Error>>,
) -> Result<(Bytes, bool), Error> {
    let mut slab = BytesMut::new();
    while slab.len() < limit {
        if remainder.is_empty() {
            match next_source_chunk(stream, tasks).await? {
                None => return Ok((slab.freeze(), true)),
                Some(Ok(bytes)) => *remainder = bytes,
                Some(Err(e)) => {
                    return Err(
                        Error::stream_io("reading upload body failed").with_source(Box::new(e))
                    );
                }
            }
            if remainder.is_empty() {
                continue;
            }
        }
        let count = (limit - slab.len()).min(remainder.len());
        slab.extend_from_slice(&remainder.split_to(count));
    }
    Ok((slab.freeze(), false))
}

#[cfg(all(test, feature = "simulator"))]
mod start_cleanup_tests {
    use crate::files::compose::{ComposeCancellation, ComposeOptions, ComposePart};
    use crate::transport::{BoxFuture, HttpTransport, ScriptedFailure, Simulator, TransportError};
    use crate::{Client, ClientOptions, Error, ErrorKind, UploadOptions, UploadStream};
    use bytes::Bytes;
    use http::{Request, Response};
    use serde_json::{Value, json};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[derive(Clone, Debug)]
    enum StartCancellation {
        Upload(tokio::sync::watch::Sender<bool>),
        Compose(ComposeCancellation),
    }

    #[derive(Clone, Debug)]
    enum CancelReply {
        Success,
        Rejected,
        Stalled(Arc<AtomicUsize>),
    }

    struct PendingCancel(Arc<AtomicUsize>);

    impl Drop for PendingCancel {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[derive(Debug)]
    struct MalformedStart {
        simulator: Simulator,
        cancellation: Option<StartCancellation>,
        cancel_reply: CancelReply,
    }

    impl HttpTransport for MalformedStart {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let is_start = request.uri().path().ends_with("/b2_start_large_file");
            let cancel_reply = self.cancel_reply.clone();
            let is_cancel = request.uri().path().ends_with("/b2_cancel_large_file");
            let response = self.simulator.execute(request);
            let cancellation = self.cancellation.clone();
            Box::pin(async move {
                let mut response = response.await?;
                if is_cancel && let CancelReply::Stalled(dropped) = cancel_reply {
                    assert!(!response.status().is_success());
                    let _pending = PendingCancel(dropped);
                    return std::future::pending().await;
                }
                if is_start && response.status().is_success() {
                    // The simulator has already created the unfinished file.
                    let mut body: Value = serde_json::from_slice(response.body()).unwrap();
                    body["uploadTimestamp"] = json!("not a timestamp");
                    *response.body_mut() = Bytes::from(body.to_string());
                    if let Some(cancellation) = cancellation {
                        match cancellation {
                            StartCancellation::Upload(signal) => {
                                signal.send_replace(true);
                            }
                            StartCancellation::Compose(token) => token.cancel(),
                        }
                        // Under the paused test clock, the caller observes cancellation
                        // while the response is still pending.
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    }
                }
                Ok(response)
            })
        }
    }

    enum StartPath {
        KnownLength,
        Stream,
        Compose,
    }

    async fn malformed_start_client(
        cancel_reply: CancelReply,
        cancellation: Option<StartCancellation>,
    ) -> (Simulator, crate::types::BucketId, Client) {
        let failures = match cancel_reply {
            CancelReply::Success => vec![],
            CancelReply::Rejected | CancelReply::Stalled(_) => (1..=2)
                .map(|attempt| {
                    ScriptedFailure::new(
                        "b2_cancel_large_file",
                        attempt,
                        400,
                        "bad_request",
                        "cancel failed",
                    )
                })
                .collect(),
        };
        let sim = Simulator::new().with_failures(failures);
        let bucket = sim.seed("malformed-multipart-start");
        let client = Client::new(
            "id",
            "simulator-key",
            ClientOptions::new()
                .transport(Arc::new(MalformedStart {
                    simulator: sim.clone(),
                    cancellation,
                    cancel_reply,
                }))
                .api_base("http://b2sim.invalid")
                .danger_accept_any_host(),
        )
        .await
        .unwrap();
        (sim, bucket, client)
    }

    async fn run_malformed_start(
        path: StartPath,
        cancel_reply: CancelReply,
        cancellation: Option<StartCancellation>,
    ) -> (Error, Value) {
        let (sim, bucket, client) =
            malformed_start_client(cancel_reply, cancellation.clone()).await;
        let files = client.files();
        let part_size = 5_000_000;
        let mut options = UploadOptions::default().part_size(part_size);
        if let Some(StartCancellation::Upload(signal)) = &cancellation {
            options = options.cancel_signal(signal.subscribe());
        }
        let data = Bytes::from(vec![1; part_size as usize + 1]);
        let name = "malformed-start";
        let error = match path {
            StartPath::KnownLength => files
                .upload(&bucket, name, data, options)
                .await
                .unwrap_err(),
            StartPath::Stream => {
                let body = UploadStream::new(futures_util::stream::iter([Ok(data)]));
                files
                    .upload(&bucket, name, body, options)
                    .await
                    .unwrap_err()
            }
            StartPath::Compose => {
                let parts = vec![
                    ComposePart::upload(
                        Box::new(std::io::Cursor::new(data.slice(..part_size as usize))),
                        part_size,
                    ),
                    ComposePart::upload(
                        Box::new(std::io::Cursor::new(data.slice(part_size as usize..))),
                        1,
                    ),
                ];
                let mut options = ComposeOptions::default();
                if let Some(StartCancellation::Compose(token)) = &cancellation {
                    options = options.cancellation(token.clone());
                }
                files
                    .compose(&bucket, name, parts, options)
                    .await
                    .unwrap_err()
            }
        };
        if cancellation.is_none() {
            assert_eq!(error.kind(), ErrorKind::Serialization);
        }
        assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
        assert_eq!(
            sim.calls().get("b2_cancel_large_file"),
            Some(&1),
            "the malformed start must cancel the unfinished file"
        );
        assert_eq!(sim.calls().get("b2_get_upload_part_url"), None);
        assert_eq!(sim.calls().get("b2_finish_large_file"), None);

        let response = client
            .send_api(
                "b2_list_unfinished_large_files",
                Bytes::from(json!({"bucketId": bucket}).to_string()),
            )
            .await
            .unwrap();
        assert!(response.status().is_success());
        let listing: Value = serde_json::from_slice(response.body()).unwrap();
        (error, listing)
    }

    #[tokio::test]
    async fn known_length_malformed_start_cancels_unfinished_file() {
        let (error, listing) =
            run_malformed_start(StartPath::KnownLength, CancelReply::Success, None).await;
        assert_eq!(listing["files"], json!([]));
        assert_eq!(error.orphaned_file_id(), None);
    }

    #[tokio::test]
    async fn stream_malformed_start_cancels_unfinished_file() {
        let (error, listing) =
            run_malformed_start(StartPath::Stream, CancelReply::Success, None).await;
        assert_eq!(listing["files"], json!([]));
        assert_eq!(error.orphaned_file_id(), None);
    }

    #[tokio::test]
    async fn compose_malformed_start_cancels_unfinished_file() {
        let (error, listing) =
            run_malformed_start(StartPath::Compose, CancelReply::Success, None).await;
        assert_eq!(listing["files"], json!([]));
        assert_eq!(error.orphaned_file_id(), None);
    }

    async fn assert_orphan_after_failed_cancel(
        path: StartPath,
        cancel_reply: CancelReply,
        cancellation: Option<StartCancellation>,
    ) {
        let (error, listing) = run_malformed_start(path, cancel_reply, cancellation).await;
        let unfinished = listing["files"].as_array().unwrap();
        assert_eq!(unfinished.len(), 1);
        let id = error.orphaned_file_id().expect("report unfinished file ID");
        assert_eq!(Some(id.as_str()), unfinished[0]["fileId"].as_str());
        assert_eq!(error.kind(), ErrorKind::Serialization);
    }

    #[tokio::test]
    async fn malformed_start_reports_orphan_id_when_cancel_fails() {
        assert_orphan_after_failed_cancel(StartPath::KnownLength, CancelReply::Rejected, None)
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_upload_preserves_malformed_start_orphan_id() {
        let (signal, _) = tokio::sync::watch::channel(false);
        assert_orphan_after_failed_cancel(
            StartPath::KnownLength,
            CancelReply::Rejected,
            Some(StartCancellation::Upload(signal)),
        )
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_compose_preserves_malformed_start_orphan_id() {
        assert_orphan_after_failed_cancel(
            StartPath::Compose,
            CancelReply::Rejected,
            Some(StartCancellation::Compose(ComposeCancellation::new())),
        )
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_upload_keeps_orphan_id_after_cleanup_timeout() {
        let (signal, _) = tokio::sync::watch::channel(false);
        assert_orphan_after_failed_cancel(
            StartPath::KnownLength,
            CancelReply::Stalled(Arc::default()),
            Some(StartCancellation::Upload(signal)),
        )
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_compose_keeps_orphan_id_after_cleanup_timeout() {
        assert_orphan_after_failed_cancel(
            StartPath::Compose,
            CancelReply::Stalled(Arc::default()),
            Some(StartCancellation::Compose(ComposeCancellation::new())),
        )
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_malformed_start_bounds_background_cancel() {
        let dropped = Arc::new(AtomicUsize::new(0));
        let (sim, bucket, client) =
            malformed_start_client(CancelReply::Stalled(dropped.clone()), None).await;
        let files = client.files();
        let tracker = crate::files::upload::CleanupTracker::default();
        let upload = files.upload(
            &bucket,
            "dropped-cleanup",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default()
                .part_size(5_000_000)
                .cleanup_tracker(tracker.clone()),
        );
        let result = tokio::time::timeout(Duration::from_secs(1), upload).await;
        assert!(result.is_err());
        assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
        assert_eq!(dropped.load(Ordering::SeqCst), 1);

        // A timed-out cancel has an unknown outcome and does not qualify for retry.
        assert!(
            tokio::time::timeout(Duration::from_secs(61), tracker.wait())
                .await
                .expect("stalled background attempt should time out"),
        );
        assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&2));
        assert_eq!(
            dropped.load(Ordering::SeqCst),
            2,
            "background cancel future must be dropped after its attempt timeout"
        );
    }

    #[test]
    fn background_cancel_timeout_is_silent_on_stderr() {
        let (_, module) = module_path!().split_once("::").unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("{module}::dropping_malformed_start_bounds_background_cancel"),
                "--nocapture",
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.is_empty(),
            "background cancel wrote to stderr: {stderr}"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}"
        );
    }

    #[derive(Debug)]
    struct RetryAfterCancel {
        simulator: Simulator,
        attempts: AtomicUsize,
    }

    impl HttpTransport for RetryAfterCancel {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let is_cancel = request.uri().path().ends_with("/b2_cancel_large_file");
            Box::pin(async move {
                if is_cancel {
                    let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_secs(if attempt == 4 { 31 } else { 30 }))
                        .await;
                }
                let mut response = self.simulator.execute(request).await?;
                if is_cancel && response.status() == 429 {
                    response.headers_mut().insert(
                        http::header::RETRY_AFTER,
                        http::HeaderValue::from_static("64"),
                    );
                }
                Ok(response)
            })
        }
    }

    async fn retry_after_cancel_client(
        failed_attempts: u64,
    ) -> (Arc<RetryAfterCancel>, crate::types::BucketId, Client) {
        let sim = Simulator::new().with_failures(
            (1..=failed_attempts)
                .map(|attempt| {
                    ScriptedFailure::new(
                        "b2_cancel_large_file",
                        attempt,
                        429,
                        "too_many_requests",
                        "retry later",
                    )
                })
                .collect(),
        );
        let bucket = sim.seed("background-cancel-retry");
        let transport = Arc::new(RetryAfterCancel {
            simulator: sim,
            attempts: AtomicUsize::new(0),
        });
        let client = Client::new(
            "id",
            "simulator-key",
            ClientOptions::new()
                .transport(transport.clone())
                .api_base("http://b2sim.invalid")
                .danger_accept_any_host(),
        )
        .await
        .unwrap();
        (transport, bucket, client)
    }

    async fn assert_background_cancel_retries(compose: bool) {
        let (transport, bucket, client) = retry_after_cancel_client(4).await;
        let sim = &transport.simulator;
        let list_unfinished = || async {
            let response = client
                .send_api(
                    "b2_list_unfinished_large_files",
                    Bytes::from(json!({"bucketId": bucket}).to_string()),
                )
                .await
                .unwrap();
            assert!(response.status().is_success());
            serde_json::from_slice::<Value>(response.body()).unwrap()
        };

        if compose {
            let (_writer, reader) = tokio::io::duplex(1);
            let files = client.files();
            let compose = files.compose(
                &bucket,
                "background-cancel-retry",
                vec![
                    ComposePart::upload(Box::new(reader), 5_000_000),
                    ComposePart::upload(Box::new(std::io::Cursor::new(vec![1])), 1),
                ],
                ComposeOptions::default(),
            );
            tokio::pin!(compose);
            assert!(futures_util::poll!(&mut compose).is_pending());
        } else {
            let start = client
                .files()
                .start_large_file(
                    &bucket,
                    "background-cancel-retry",
                    &UploadOptions::default(),
                )
                .await
                .unwrap();
            drop(super::CancelOnDrop {
                client: client.clone(),
                id: Some(start.file_id),
                runtime: Some(tokio::runtime::Handle::current()),
                tasks: None,
                cleanup_tracker: None,
            });
        }
        tokio::task::yield_now().await;
        assert_eq!(transport.attempts.load(Ordering::SeqCst), 1);
        assert_eq!(
            list_unfinished().await["files"].as_array().unwrap().len(),
            1
        );

        tokio::time::sleep(Duration::from_secs(406)).await;
        assert_eq!(
            list_unfinished().await["files"].as_array().unwrap().len(),
            1
        );
        tokio::time::sleep(Duration::from_secs(2)).await;
        let remaining = list_unfinished().await;
        assert_eq!(
            (
                sim.calls().get("b2_cancel_large_file").copied(),
                &remaining["files"]
            ),
            (Some(5), &json!([])),
            "background cleanup must honor Retry-After and cancel the unfinished upload",
        );
    }

    #[tokio::test(start_paused = true)]
    async fn background_upload_cancel_honors_retry_after() {
        assert_background_cancel_retries(false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn background_compose_cancel_honors_retry_after() {
        assert_background_cancel_retries(true).await;
    }

    #[tokio::test(start_paused = true)]
    async fn background_cancel_exhaustion_preserves_orphan_id() {
        let (transport, bucket, client) = retry_after_cancel_client(5).await;
        let start = client
            .files()
            .start_large_file(&bucket, "exhausted-cancel", &UploadOptions::default())
            .await
            .unwrap();
        let id = start.file_id;
        let error = tokio::time::timeout(
            Duration::from_secs(408),
            super::cancel_large_file_in_background(&client, &id),
        )
        .await
        .expect("background cancel must finish after the fifth response")
        .unwrap_err();
        assert_eq!(error.status(), Some(429));
        assert_eq!(error.orphaned_file_id(), Some(&id));
        assert_eq!(transport.attempts.load(Ordering::SeqCst), 5);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_compose_returns_cancelled_after_successful_cleanup() {
        let (error, listing) = run_malformed_start(
            StartPath::Compose,
            CancelReply::Success,
            Some(StartCancellation::Compose(ComposeCancellation::new())),
        )
        .await;
        assert_eq!(listing["files"], json!([]));
        assert_eq!(error.orphaned_file_id(), None);
        assert_eq!(error.kind(), ErrorKind::Cancelled);
    }
}

#[cfg(test)]
mod size_tests {
    use super::{checked_part_size, validate_large_layout};
    #[cfg(feature = "simulator")]
    #[tokio::test]
    async fn cancelled_before_multipart_start_sends_no_write() {
        use std::sync::Arc;
        let sim = crate::transport::Simulator::new();
        let bucket = sim.seed("cancel-before-multipart-start");
        let client = crate::Client::new(
            "id",
            "simulator-key",
            crate::ClientOptions::new()
                .transport(Arc::new(sim.clone()))
                .api_base("http://b2sim.invalid")
                .danger_accept_any_host(),
        )
        .await
        .unwrap();
        let (_, signal) = tokio::sync::watch::channel(true);
        let body = bytes::Bytes::from(vec![1; 5_000_001]);
        let options = crate::UploadOptions::default()
            .part_size(5_000_000)
            .cancel_signal(signal);
        let error = client
            .files()
            .upload_large(&bucket, "file", &body, options, body.len() as u64)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Cancelled);
        assert_eq!(sim.calls().get("b2_start_large_file"), None);
        assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
    }
    #[cfg(feature = "simulator")]
    #[tokio::test]
    async fn resume_disabled_cancel_signal_cleanup_failure_reports_orphan_id() {
        use crate::transport::{BoxFuture, HttpTransport, RequestBody, Simulator, TransportError};
        use bytes::Bytes;
        use http::{Request, Response};
        use std::sync::Arc;
        #[derive(Debug)]
        struct CancelAfterStart {
            sim: Simulator,
            signal: tokio::sync::watch::Sender<bool>,
        }
        impl HttpTransport for CancelAfterStart {
            fn execute(
                &self,
                request: Request<Bytes>,
            ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
                let start = request.uri().path().ends_with("b2_start_large_file");
                let response = self.sim.execute(request);
                let signal = self.signal.clone();
                Box::pin(async move {
                    let response = response.await?;
                    if start {
                        signal.send_replace(true);
                    }
                    Ok(response)
                })
            }
            fn execute_upload(
                &self,
                request: Request<RequestBody>,
            ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
                self.sim.execute_upload(request)
            }
        }
        let sim = Simulator::new().with_failures(vec![crate::transport::ScriptedFailure::new(
            "b2_cancel_large_file",
            1,
            400,
            "bad_request",
            "cancel failed",
        )]);
        let bucket = sim.seed("disabled-cancel-signal");
        let (signal, receiver) = tokio::sync::watch::channel(false);
        let client = crate::Client::new(
            "id",
            "simulator-key",
            crate::ClientOptions::new()
                .transport(Arc::new(CancelAfterStart {
                    sim: sim.clone(),
                    signal,
                }))
                .api_base("http://b2sim.invalid")
                .danger_accept_any_host(),
        )
        .await
        .unwrap();
        let body = Bytes::from(vec![1; 5_000_001]);
        let options = crate::UploadOptions::default()
            .part_size(5_000_000)
            .cancel_signal(receiver);
        let error = client
            .files()
            .upload_large(&bucket, "target", &body, options, body.len() as u64)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Cancelled);
        assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
        assert_eq!(sim.calls().get("b2_finish_large_file"), None);
        let response = client
            .send_api(
                "b2_list_unfinished_large_files",
                Bytes::from(serde_json::json!({"bucketId":bucket}).to_string()),
            )
            .await
            .unwrap();
        let page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
        let id = page["files"][0]["fileId"]
            .as_str()
            .expect("orphan remains visible");
        assert!(error.to_string().contains("cleanup failed"), "{error}");
        assert!(
            error.to_string().contains(id),
            "error must identify orphan {id}: {error}"
        );
    }
    #[cfg(feature = "simulator")]
    #[tokio::test]
    async fn unknown_stream_limit_cancels_without_uploading_extra_part() {
        use bytes::Bytes;
        use std::sync::Arc;
        let sim = crate::transport::Simulator::new();
        let bucket = sim.seed("mock-sized-part-limit");
        let client = crate::Client::new(
            "id",
            "simulator-key",
            crate::ClientOptions::new()
                .transport(Arc::new(sim.clone()))
                .api_base("http://b2sim.invalid")
                .danger_accept_any_host(),
        )
        .await
        .unwrap();
        let source = crate::UploadStream::new(futures_util::stream::once(async {
            Ok(Bytes::from(vec![1; 10_000_001]))
        }));
        let error = client
            .files()
            .upload_unknown_with_limit(
                &bucket,
                "limited",
                &source,
                crate::UploadOptions::default()
                    .part_size(5_000_000)
                    .concurrency(1),
                2,
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
        assert_eq!(sim.calls().get("b2_upload_part"), Some(&2));
        assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
        assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    }
    #[tokio::test]
    async fn cancelled_part_task_is_reported_as_a_multipart_io_failure() {
        let task = tokio::spawn(std::future::pending::<Result<(), crate::Error>>());
        task.abort();
        let error = super::check_part_task(task.await).unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::StreamIo);
        assert!(error.to_string().contains("multipart upload task failed"));
    }

    #[tokio::test]
    async fn multipart_hash_rejects_source_length_mismatches() {
        use crate::ErrorKind;
        let source = bytes::Bytes::from_static(b"abc");
        for (length, message) in [
            (2, "upload body exceeds declared length"),
            (4, "upload body shorter than declared length"),
        ] {
            let error = super::hash_source(&source, Some(length)).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::StreamIo);
            assert!(error.to_string().contains(message));
        }
        assert_eq!(
            super::hash_source(&source, Some(3))
                .await
                .unwrap()
                .to_string(),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }

    #[tokio::test]
    async fn multipart_hash_preserves_the_io_cause_for_open_and_read_failures() {
        use crate::files::upload::UploadBody as _;
        use crate::transport::{BoxFuture, RequestBody};
        use std::io::{Error, ErrorKind};

        struct FailedOpen;
        impl crate::files::upload::UploadBody for FailedOpen {
            fn len(&self) -> Option<u64> {
                Some(1)
            }
            fn replayable(&self) -> bool {
                true
            }
            fn open(&self) -> BoxFuture<'_, Result<RequestBody, Error>> {
                Box::pin(async { Err(Error::new(ErrorKind::NotFound, "source removed")) })
            }
        }

        let open = super::hash_source(&FailedOpen, Some(1)).await.unwrap_err();
        assert_eq!(open.kind(), crate::ErrorKind::StreamIo);
        assert!(open.to_string().contains("opening upload body"));
        let read_failure = crate::UploadStream::new(futures_util::stream::iter([Err(Error::new(
            ErrorKind::BrokenPipe,
            "source closed",
        ))]));
        assert!(!read_failure.replayable());
        let read = super::hash_source(&read_failure, None).await.unwrap_err();
        assert_eq!(read.kind(), crate::ErrorKind::StreamIo);
        assert!(read.to_string().contains("reading upload body"));
        for (diagnostic, kind) in [(open, ErrorKind::NotFound), (read, ErrorKind::BrokenPipe)] {
            let source = std::error::Error::source(&diagnostic).unwrap();
            assert_eq!(source.downcast_ref::<Error>().unwrap().kind(), kind);
        }
    }

    #[test]
    fn multipart_layout_rejects_zero_size_and_a_single_part() {
        for (length, size, diagnostic) in [
            (10, 0, "part size must not be zero"),
            (10, 10, "large upload requires at least two parts"),
        ] {
            let error = validate_large_layout(length, size).unwrap_err();
            assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
            assert!(error.to_string().contains(diagnostic));
        }
    }

    #[test]
    fn unknown_stream_part_limit_rejects_part_10001() {
        assert!(super::validate_unknown_part_count(9_999, 10_000).is_ok());
        let error = super::validate_unknown_part_count(10_000, 10_000).unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
        assert!(error.to_string().contains("10000"));
    }
    #[test]
    fn validates_large_file_size_and_part_count_boundaries() {
        assert_eq!(
            validate_large_layout(50_000_000_000, 5_000_000).unwrap(),
            10_000
        );
        let error = validate_large_layout(50_000_000_001, 5_000_000).unwrap_err();
        assert!(error.to_string().contains("5000001"));
        let error = validate_large_layout(10_000_000_000_001, 1_000_000_001).unwrap_err();
        assert!(error.to_string().contains("10 TB"));
    }
    #[test]
    fn rejects_part_size_exceeding_simulated_32_bit_address_space() {
        assert_eq!(
            checked_part_size(4_294_967_295, u32::MAX as u64).unwrap() as u64,
            4_294_967_295
        );
        assert!(checked_part_size(4_294_967_296, u32::MAX as u64).is_err());
        assert!(checked_part_size(5_000_000_000, u32::MAX as u64).is_err());
    }
}
