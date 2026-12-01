//! Internal sequential multipart implementation for known-length uploads.
use crate::error::Error;
use crate::files::FilesClient;
use crate::files::upload::{UploadBody, UploadOptions, UploadResult, UploadVerification};
use crate::transport::RequestBody;
use crate::types::{BucketId, FileId, Sha1Digest, file::FileVersion};
use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;
use http::{HeaderValue, Request, header};
use sha1::{Digest, Sha1};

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

struct CancelOnDrop {
    client: crate::Client,
    id: Option<FileId>,
    runtime: Option<tokio::runtime::Handle>,
    tasks: Option<tokio::task::JoinSet<Result<(), Error>>>,
}
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let mut tasks = self.tasks.take();
        if let Some(tasks) = tasks.as_mut() {
            tasks.abort_all();
        }
        if let (Some(id), Some(handle)) = (self.id.take(), self.runtime.as_ref()) {
            let client = self.client.clone();
            handle.spawn(async move {
                if let Some(tasks) = tasks.as_mut() {
                    while tasks.join_next().await.is_some() {}
                }
                let body = serde_json::json!({"fileId": id}).to_string();
                let _ = client
                    .send_api("b2_cancel_large_file", Bytes::from(body))
                    .await;
            });
        }
    }
}

struct PartUploadSettings<'a> {
    length: u64,
    part_size: usize,
    concurrency: usize,
    expected_digest: Option<Sha1Digest>,
    secure_headers: Option<&'a http::HeaderMap>,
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
        let digest = match options.whole_file_sha1.or_else(|| body.checksum()) {
            Some(digest) => Some(digest),
            None if body.replayable() => Some(hash_source(body, Some(length)).await?),
            None => None,
        };
        if let Some(digest) = digest {
            if options.file_info.len() >= 10 {
                return Err(Error::invalid_config(
                    "large upload needs one file information slot for SHA-1",
                ));
            }
            options
                .file_info
                .push(("large_file_sha1".into(), digest.to_string()));
        }
        let (id, secure_headers) = self.start_large_file(bucket, name, &options).await?;
        let mut guard = CancelOnDrop {
            client: self.client.clone(),
            id: Some(id.clone()),
            runtime: tokio::runtime::Handle::try_current().ok(),
            tasks: Some(tokio::task::JoinSet::new()),
        };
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
                },
                guard.tasks.as_mut().expect("multipart task set exists"),
            )
            .await;
        if result.is_err() {
            let cancel = serde_json::json!({"fileId":id}).to_string();
            let _ = self
                .client
                .send_api("b2_cancel_large_file", Bytes::from(cancel))
                .await;
            guard.id = None;
            return result
                .map(|version| UploadResult::new(version, UploadVerification::Unavailable));
        }
        guard.id = None;
        result.map(|version| {
            UploadResult::new(
                version,
                if digest.is_some() {
                    UploadVerification::Verified
                } else {
                    UploadVerification::Unavailable
                },
            )
        })
    }

    async fn start_large_file(
        &self,
        bucket: &BucketId,
        name: &str,
        options: &UploadOptions,
    ) -> Result<(FileId, Option<http::HeaderMap>), Error> {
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
        let start: FileVersion = serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("invalid start large file response"))?;
        Ok((start.file_id, secure_headers))
    }

    async fn send_large_parts<B: UploadBody>(
        &self,
        id: &FileId,
        body: &B,
        settings: PartUploadSettings<'_>,
        tasks: &mut tokio::task::JoinSet<Result<(), Error>>,
    ) -> Result<FileVersion, Error> {
        let PartUploadSettings {
            length,
            part_size,
            concurrency,
            expected_digest,
            secure_headers,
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
                let client = self.clone();
                let file_id = id.clone();
                let headers = secure_headers.cloned();
                tasks.spawn(async move {
                    let _permit = permit;
                    client
                        .send_large_part(&file_id, number, part, &digest, headers.as_ref())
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
        self.finish_large(id, result?).await
    }

    async fn finish_large(&self, id: &FileId, hashes: Vec<String>) -> Result<FileVersion, Error> {
        let finish = serde_json::json!({"fileId":id,"partSha1Array":hashes}).to_string();
        let (policy, sleeper, seed) = self.client.upload_retry_settings();
        crate::retry::run_finish(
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
                if matches!(file.action, crate::types::FileAction::Upload) {
                    Ok(Some(file))
                } else {
                    Ok(None)
                }
            },
        )
        .await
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
        let (id, secure_headers) = self.start_large_file(bucket, name, &options).await?;
        let mut guard = CancelOnDrop {
            client: self.client.clone(),
            id: Some(id.clone()),
            runtime: tokio::runtime::Handle::try_current().ok(),
            tasks: Some(tokio::task::JoinSet::new()),
        };
        let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(options.concurrency));
        let tasks = guard.tasks.as_mut().expect("multipart task set exists");
        let result = async {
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
                tasks.spawn(async move {
                    let _permit = permit;
                    client
                        .send_large_part(&file_id, number, current, &digest, headers.as_ref())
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
            self.finish_large(&id, hashes).await
        }
        .await;
        if result.is_err() {
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
            let cancel = serde_json::json!({"fileId":id}).to_string();
            let _ = self
                .client
                .send_api("b2_cancel_large_file", Bytes::from(cancel))
                .await;
        }
        guard.id = None;
        result.map(|version| {
            UploadResult::new(
                version,
                if expected_digest.is_some() {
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
    ) -> Result<(), Error> {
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

#[cfg(test)]
mod size_tests {
    use super::{checked_part_size, validate_large_layout};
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
