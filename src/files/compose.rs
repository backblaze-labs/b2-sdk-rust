//! Compose ordered upload and copy parts into a large file.
use crate::error::Error;
use crate::files::copy::CopyRange;
use crate::files::large_upload::FinishIdentity;
use crate::files::{FileVersion, FilesClient};
use crate::types::{BucketId, FileId};
use tokio::io::AsyncRead;

/// A part supplied by a stream or copied from an existing file version.
pub enum ComposePart {
    /// Upload the declared number of bytes from a reader.
    Upload {
        /// Source stream.
        reader: Box<dyn AsyncRead + Send + Unpin>,
        /// Declared source length.
        len: u64,
    },
    /// Copy a range or, for the final part, a whole version.
    Copy {
        /// Source file version.
        source: FileId,
        /// Optional inclusive range.
        range: Option<CopyRange>,
    },
}
impl ComposePart {
    /// Construct a streamed upload part.
    pub fn upload(reader: Box<dyn AsyncRead + Send + Unpin>, len: u64) -> Self {
        Self::Upload { reader, len }
    }
    /// Construct a copied part.
    pub fn copy(source: FileId, range: Option<CopyRange>) -> Self {
        Self::Copy { source, range }
    }
}
/// A cooperative cancellation handle for composition.
#[derive(Clone, Debug)]
pub struct ComposeCancellation(tokio::sync::watch::Sender<bool>);
impl Default for ComposeCancellation {
    fn default() -> Self {
        Self::new()
    }
}
impl ComposeCancellation {
    /// Create an uncancelled handle.
    pub fn new() -> Self {
        let (sender, _) = tokio::sync::watch::channel(false);
        Self(sender)
    }
    /// Request cancellation.
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }
    async fn cancelled(&self) {
        let mut rx = self.0.subscribe();
        loop {
            if *rx.borrow_and_update() {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }
}
/// Options for a composed file. Customer-managed encryption keys are not supported.
///
/// ```compile_fail
/// use b2_sdk::files::compose::ComposeOptions;
/// use b2_sdk::encryption::SseCustomerKey;
/// let _ = ComposeOptions::default().customer_key(SseCustomerKey::new([0; 32]));
/// ```
#[derive(Default)]
pub struct ComposeOptions {
    cancellation: Option<ComposeCancellation>,
    content_type: Option<String>,
    whole_file_sha1: Option<crate::types::Sha1Digest>,
    last_modified_millis: Option<u64>,
    retention: Option<crate::files::retention::FileRetention>,
    legal_hold: Option<crate::types::LegalHold>,
}
impl ComposeOptions {
    /// Set the content type of the composed file.
    pub fn content_type(mut self, value: impl Into<String>) -> Self {
        self.content_type = Some(value.into());
        self
    }
    /// Record a caller-provided whole-file checksum.
    pub fn whole_file_sha1(mut self, value: crate::types::Sha1Digest) -> Self {
        self.whole_file_sha1 = Some(value);
        self
    }
    /// Record the source modification time in milliseconds.
    pub fn last_modified_millis(mut self, value: u64) -> Self {
        self.last_modified_millis = Some(value);
        self
    }
    /// Apply output file retention.
    pub fn retention(mut self, value: crate::files::retention::FileRetention) -> Self {
        self.retention = Some(value);
        self
    }
    /// Apply output legal hold.
    pub fn legal_hold(mut self, value: crate::types::LegalHold) -> Self {
        self.legal_hold = Some(value);
        self
    }
    /// Attach a cooperative cancellation handle.
    pub fn cancellation(mut self, value: ComposeCancellation) -> Self {
        self.cancellation = Some(value);
        self
    }
}

fn checked_total(total: u64, size: u64) -> Result<u64, Error> {
    const MAX: u64 = 10_000_000_000_000;
    if total > MAX || size > MAX - total {
        return Err(Error::invalid_config("compose exceeds 10 TB"));
    }
    Ok(total + size)
}

fn validate_layout(parts: &[ComposePart]) -> Result<(), Error> {
    if !(2..=10_000).contains(&parts.len()) {
        return Err(Error::invalid_config("compose requires 2 to 10000 parts"));
    }
    let mut total = 0u64;
    for (i, part) in parts.iter().enumerate() {
        let size = match part {
            ComposePart::Upload { len, .. } => Some(*len),
            ComposePart::Copy {
                range: Some(range), ..
            } => {
                let (start, end) = range.bounds();
                if end > i64::MAX as u64 {
                    return Err(Error::invalid_config(format!(
                        "part {}: range exceeds 63-bit bounds",
                        i + 1
                    )));
                }
                Some(end - start + 1)
            }
            ComposePart::Copy { range: None, .. } if i + 1 == parts.len() => None,
            ComposePart::Copy { range: None, .. } => {
                return Err(Error::invalid_config(format!(
                    "part {}: non-final copy requires a range",
                    i + 1
                )));
            }
        };
        if let Some(size) = size {
            if size == 0 || size > 5_000_000_000 || (i + 1 != parts.len() && size < 5_000_000) {
                return Err(Error::invalid_config(format!(
                    "part {}: invalid size",
                    i + 1
                )));
            }
            total = checked_total(total, size)?;
        }
    }
    Ok(())
}
impl FilesClient {
    /// Compose parts sequentially into a new file version.
    ///
    /// Uploaded parts are spooled to temporary files so their contents can be retried without
    /// buffering an entire part in memory. Caller-provided metadata is not independently verified.
    /// Explicit failures and cooperative cancellation await bounded cleanup while the upload can
    /// still be known to be unfinished. If cleanup fails or times out, the error exposes its ID
    /// via [`Error::orphaned_file_id`].
    /// Before finish begins, drop or panic triggers best-effort cleanup on the captured runtime.
    /// A lost start or finish response can leave the remote outcome unknown. If finish may have
    /// committed, including after an HTTP 500, 502, or 504, the SDK skips cleanup and returns the
    /// error without an unfinished-file ID.
    pub async fn compose(
        &self,
        bucket: &BucketId,
        name: &str,
        parts: Vec<ComposePart>,
        options: ComposeOptions,
    ) -> Result<FileVersion, Error> {
        validate_layout(&parts)?;
        if options
            .cancellation
            .as_ref()
            .is_some_and(|token| *token.0.borrow())
        {
            return Err(Error::new(
                crate::ErrorKind::Cancelled,
                "composition cancelled",
            ));
        }
        let mut upload_options = crate::UploadOptions::default().content_type(
            options
                .content_type
                .as_deref()
                .unwrap_or("application/octet-stream"),
        );
        if let Some(value) = options.whole_file_sha1 {
            upload_options = upload_options.file_info("large_file_sha1", value.to_string());
        }
        if let Some(value) = options.last_modified_millis {
            upload_options =
                upload_options.file_info("src_last_modified_millis", value.to_string());
        }
        if let Some(value) = options.retention {
            upload_options = upload_options.retention(value);
        }
        if let Some(value) = options.legal_hold {
            upload_options = upload_options.legal_hold(value);
        }
        let start = if let Some(token) = &options.cancellation {
            let start = self.start_large_file(bucket, name, &upload_options);
            tokio::pin!(start);
            tokio::select! {
                result = &mut start => result?,
                _ = token.cancelled() => match tokio::time::timeout(std::time::Duration::from_secs(30), &mut start).await {
                    Ok(Ok(start)) => start,
                    _ => return Err(Error::new(crate::ErrorKind::Cancelled, "composition cancelled; start outcome may be unknown")),
                },
            }
        } else {
            self.start_large_file(bucket, name, &upload_options).await?
        };
        let (id, _) = self
            .validate_large_file_start(start, &upload_options)
            .await
            .map_err(|error| {
                if error.orphaned_file_id().is_none()
                    && options
                        .cancellation
                        .as_ref()
                        .is_some_and(|token| *token.0.borrow())
                {
                    Error::new(
                        crate::ErrorKind::Cancelled,
                        "composition cancelled during multipart start",
                    )
                } else {
                    error
                }
            })?;
        let mut guard = CancelGuard {
            #[cfg(all(test, feature = "simulator"))]
            test_name: name.to_owned(),
            client: self.client.clone(),
            id: Some(id.clone()),
            runtime: tokio::runtime::Handle::current(),
        };
        let work = async {
            let mut hashes = Vec::with_capacity(parts.len());
            let mut length = 0;
            let mut cached = None;
            for (index, part) in parts.into_iter().enumerate() {
                let number = index as u32 + 1;
                let digest = match part {
                    ComposePart::Copy { source, range } => {
                        let options = range
                            .map_or_else(crate::files::copy::CopyPartOptions::default, |range| {
                                crate::files::copy::CopyPartOptions::default().range(range)
                            });
                        let copied = self.copy_part(&source, &id, number, options).await?;
                        if let Some(range) = range {
                            let (start, end) = range.bounds();
                            if copied.content_length != end - start + 1 {
                                return Err(Error::serialization("copied range length mismatch"));
                            }
                        }
                        length = checked_total(length, copied.content_length)?;
                        copied.content_sha1
                    }
                    ComposePart::Upload { reader, len } => {
                        length = checked_total(length, len)?;
                        let (file, digest) = spool(reader, len).await?;
                        send_upload(self, &id, number, len, file, digest, &mut cached).await?
                    }
                };
                hashes.push(digest);
            }
            self.finish_large(
                &id,
                hashes,
                FinishIdentity {
                    length,
                    digest: options.whole_file_sha1,
                    started_here: true,
                },
                &mut guard.id,
            )
            .await
        };
        let work = if let Some(token) = &options.cancellation {
            tokio::select! { biased; _ = token.cancelled() => Err(Error::new(crate::ErrorKind::Cancelled, "composition cancelled")), result = work => result }
        } else {
            work.await
        };
        match work {
            Ok((file, _)) => {
                guard.id = None;
                Ok(file)
            }
            Err(error) if guard.id.is_none() => Err(error),
            Err(error) => {
                let cleanup = tokio::time::timeout(
                    std::time::Duration::from_secs(30),
                    cancel(&self.client, &id),
                )
                .await;
                guard.id = None;
                match cleanup {
                    Ok(Ok(())) => Err(error),
                    Ok(Err(cleanup)) => Err(error.with_failed_upload_cleanup(&id, Some(&cleanup))),
                    Err(_) => Err(error.with_orphaned_upload(&id)),
                }
            }
        }
    }
}

#[derive(Clone)]
struct PartEndpoint {
    url: String,
    token: crate::Secret<String>,
}

#[cfg(all(test, feature = "simulator"))]
static TEST_GUARD_DROP: std::sync::Mutex<Option<(String, std::sync::mpsc::Sender<bool>)>> =
    std::sync::Mutex::new(None);

struct CancelGuard {
    #[cfg(all(test, feature = "simulator"))]
    test_name: String,
    client: crate::Client,
    id: Option<FileId>,
    runtime: tokio::runtime::Handle,
}
impl Drop for CancelGuard {
    fn drop(&mut self) {
        #[cfg(all(test, feature = "simulator"))]
        if let Some((_, sender)) = TEST_GUARD_DROP
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(name, _)| name == &self.test_name)
        {
            let _ = sender.send(self.id.is_some());
        }
        if let Some(id) = self.id.take() {
            let client = self.client.clone();
            self.runtime.spawn(async move {
                let _ = super::large_upload::cancel_large_file_in_background(&client, &id).await;
            });
        }
    }
}
async fn cancel(client: &crate::Client, id: &FileId) -> Result<(), Error> {
    let body = serde_json::json!({"fileId":id}).to_string();
    let response = client
        .send_api("b2_cancel_large_file", bytes::Bytes::from(body))
        .await?;
    if !response.status().is_success() {
        return Err(client.upload_response_error(&response, &[], None, false));
    }
    Ok(())
}

async fn spool(
    reader: Box<dyn AsyncRead + Send + Unpin>,
    len: u64,
) -> Result<(std::fs::File, String), Error> {
    use sha1::{Digest, Sha1};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut reader = reader.take(len);
    let temp = tempfile::tempfile()
        .map_err(|e| Error::stream_io("creating temporary part failed").with_source(Box::new(e)))?;
    let mut file = tokio::fs::File::from_std(temp);
    let mut hash = Sha1::new();
    let mut size = 0u64;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let n = reader.read(&mut buffer).await.map_err(|e| {
            Error::stream_io("reading compose part failed").with_source(Box::new(e))
        })?;
        if n == 0 {
            break;
        }
        size = size
            .checked_add(n as u64)
            .ok_or_else(|| Error::stream_io("part length overflow"))?;
        file.write_all(&buffer[..n]).await.map_err(|e| {
            Error::stream_io("writing temporary part failed").with_source(Box::new(e))
        })?;
        hash.update(&buffer[..n]);
    }
    if size != len {
        return Err(Error::stream_io(
            "compose part shorter than declared length",
        ));
    }
    file.flush()
        .await
        .map_err(|e| Error::stream_io("flushing temporary part failed").with_source(Box::new(e)))?;
    Ok((
        file.into_std().await,
        crate::types::Sha1Digest(hash.finalize().into()).to_string(),
    ))
}

async fn send_upload(
    files: &FilesClient,
    id: &FileId,
    number: u32,
    len: u64,
    file: std::fs::File,
    digest: String,
    cached: &mut Option<PartEndpoint>,
) -> Result<String, Error> {
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let cached_endpoint = Arc::new(tokio::sync::Mutex::new(cached.take()));
    let mut first = true;
    let (original_policy, sleeper, seed) = files.client.upload_retry_settings();
    let mut policy = *original_policy;
    policy.transfer_tries = policy.transfer_tries.min(5);
    let result = crate::retry::run_upload(
        &policy,
        sleeper,
        seed,
        || {
            let cached_endpoint = cached_endpoint.clone();
            let use_cached = first;
            first = false;
            async move {
                if use_cached && let Some(endpoint) = cached_endpoint.lock().await.take() {
                    return Ok(endpoint);
                }
                let payload = serde_json::json!({"fileId":id}).to_string();
                let response = files
                    .client
                    .send_api("b2_get_upload_part_url", bytes::Bytes::from(payload))
                    .await
                    .map_err(|e| files.client.upload_operation_error(e, None))?;
                if !response.status().is_success() {
                    return Err(files
                        .client
                        .upload_response_error(&response, &[], None, false));
                }
                let value: serde_json::Value = serde_json::from_slice(response.body())
                    .map_err(|_| Error::serialization("invalid part endpoint response"))?;
                let url = value["uploadUrl"]
                    .as_str()
                    .ok_or_else(|| Error::serialization("missing part upload URL"))?
                    .to_owned();
                files.client.validate_upload_url(&url)?;
                let token = value["authorizationToken"]
                    .as_str()
                    .ok_or_else(|| Error::serialization("missing part upload token"))?
                    .to_owned();
                Ok(PartEndpoint {
                    url,
                    token: crate::Secret::new(token),
                })
            }
        },
        |endpoint: PartEndpoint, _| {
            let cached_endpoint = cached_endpoint.clone();
            let file = file.try_clone();
            let digest = digest.clone();
            async move {
                let file = file.map_err(|e| {
                    Error::stream_io("reopening temporary part failed").with_source(Box::new(e))
                })?;
                let mut file = tokio::fs::File::from_std(file);
                file.seek(std::io::SeekFrom::Start(0)).await.map_err(|e| {
                    Error::stream_io("rewinding temporary part failed").with_source(Box::new(e))
                })?;
                let consumed = Arc::new(std::sync::atomic::AtomicU64::new(0));
                let counter = consumed.clone();
                let stream = futures_util::stream::try_unfold(
                    (file, len, counter),
                    |(mut file, remaining, counter)| async move {
                        if remaining == 0 {
                            return Ok(None);
                        }
                        let mut buf = vec![0; remaining.min(64 * 1024) as usize];
                        let n = file.read(&mut buf).await?;
                        if n == 0 {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::UnexpectedEof,
                                "temporary part truncated",
                            ));
                        }
                        buf.truncate(n);
                        counter.fetch_add(n as u64, std::sync::atomic::Ordering::Release);
                        Ok(Some((
                            bytes::Bytes::from(buf),
                            (file, remaining - n as u64, counter),
                        )))
                    },
                );
                let mut token = http::HeaderValue::from_str(endpoint.token.expose())
                    .map_err(|_| Error::invalid_config("invalid part token"))?;
                token.set_sensitive(true);
                let request = http::Request::post(&endpoint.url)
                    .header(http::header::AUTHORIZATION, token)
                    .header(http::header::CONTENT_LENGTH, len)
                    .header("x-bz-part-number", number)
                    .header("x-bz-content-sha1", &digest)
                    .body(Box::pin(stream) as crate::transport::RequestBody)
                    .map_err(|_| Error::invalid_config("invalid part upload request"))?;
                let response = files.client.execute_upload(request).await?;
                if !response.status().is_success() {
                    return Err(files.client.upload_response_error(
                        &response,
                        &[endpoint.token.expose(), &endpoint.url],
                        None,
                        true,
                    ));
                }
                if consumed.load(std::sync::atomic::Ordering::Acquire) != len {
                    return Err(Error::stream_io(
                        "part response arrived before the body was consumed",
                    ));
                }
                let part: crate::files::copy::CopiedPart = serde_json::from_slice(response.body())
                    .map_err(|_| Error::serialization("invalid upload part response"))?;
                if part.file_id != *id
                    || part.part_number != number
                    || part.content_length != len
                    || part.content_sha1 != digest
                {
                    return Err(Error::serialization("inconsistent upload part response"));
                }
                *cached_endpoint.lock().await = Some(endpoint);
                Ok(part.content_sha1)
            }
        },
    )
    .await;
    *cached = cached_endpoint.lock().await.take();
    result
}

#[cfg(test)]
mod layout_tests {
    #[cfg(feature = "simulator")]
    #[tokio::test]
    async fn compose_disarms_cleanup_guard_on_success_and_explicit_error() {
        use std::sync::Arc;
        let sim = crate::transport::Simulator::new();
        let bucket = sim.seed("compose-guard-observation");
        let client = crate::Client::new(
            "id",
            "simulator-key",
            crate::ClientOptions::new()
                .transport(Arc::new(sim))
                .api_base("http://b2sim.invalid")
                .danger_accept_any_host(),
        )
        .await
        .unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        *super::TEST_GUARD_DROP.lock().unwrap() = Some(("guard-success".into(), send.clone()));
        let parts = vec![
            super::ComposePart::upload(
                Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
                5_000_000,
            ),
            super::ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
        ];
        client
            .files()
            .compose(
                &bucket,
                "guard-success",
                parts,
                super::ComposeOptions::default(),
            )
            .await
            .unwrap();
        assert!(
            !receive.try_recv().expect("success guard was not dropped"),
            "success guard remained armed"
        );
        *super::TEST_GUARD_DROP.lock().unwrap() = Some(("guard-error".into(), send));
        let parts = vec![
            super::ComposePart::upload(Box::new(std::io::Cursor::new(vec![1])), 5_000_000),
            super::ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
        ];
        client
            .files()
            .compose(
                &bucket,
                "guard-error",
                parts,
                super::ComposeOptions::default(),
            )
            .await
            .unwrap_err();
        assert!(
            !receive.try_recv().expect("error guard was not dropped"),
            "error guard remained armed"
        );
        *super::TEST_GUARD_DROP.lock().unwrap() = None;
    }
    #[test]
    fn compose_part_count_bounds() {
        let part = || {
            super::ComposePart::upload(Box::new(std::io::Cursor::new(Vec::<u8>::new())), 5_000_000)
        };
        assert!(super::validate_layout(&[part()]).is_err());
        assert!(super::validate_layout(&[part(), part()]).is_ok());
        assert!(super::validate_layout(&(0..10_000).map(|_| part()).collect::<Vec<_>>()).is_ok());
        assert!(super::validate_layout(&(0..10_001).map(|_| part()).collect::<Vec<_>>()).is_err());
    }
    #[test]
    fn compose_part_size_bounds() {
        let upload =
            |n| super::ComposePart::upload(Box::new(std::io::Cursor::new(Vec::<u8>::new())), n);
        assert!(super::validate_layout(&[upload(5_000_000), upload(1)]).is_ok());
        assert!(super::validate_layout(&[upload(5_000_000_000), upload(5_000_000_000)]).is_ok());
        assert!(super::validate_layout(&[upload(4_999_999), upload(1)]).is_err());
        assert!(super::validate_layout(&[upload(5_000_000), upload(0)]).is_err());
        assert!(super::validate_layout(&[upload(5_000_000), upload(5_000_000_001)]).is_err());
    }
    #[test]
    fn compose_final_unknown_copy_allowed() {
        let id = crate::types::FileId::new("source").unwrap();
        let upload = || {
            super::ComposePart::upload(Box::new(std::io::Cursor::new(Vec::<u8>::new())), 5_000_000)
        };
        assert!(
            super::validate_layout(&[upload(), super::ComposePart::copy(id.clone(), None)]).is_ok()
        );
        assert!(super::validate_layout(&[super::ComposePart::copy(id, None), upload()]).is_err());
    }
    #[test]
    fn copied_range_nonzero_start_and_size_boundaries() {
        let id = crate::types::FileId::new("source").unwrap();
        let upload =
            || super::ComposePart::upload(Box::new(std::io::Cursor::new(Vec::<u8>::new())), 1);
        let valid = |start, end| {
            super::validate_layout(&[
                super::ComposePart::copy(
                    id.clone(),
                    Some(crate::files::copy::CopyRange::new(start, end).unwrap()),
                ),
                upload(),
            ])
            .is_ok()
        };
        assert!(!valid(5_000_000, 9_999_998));
        assert!(valid(5_000_000, 9_999_999));
        assert!(valid(5_000_000, 5_004_999_999));
        assert!(!valid(5_000_000, 5_005_000_000));
        assert!(valid(i64::MAX as u64 - 4_999_999, i64::MAX as u64));
        assert!(!valid(i64::MAX as u64 - 4_999_998, i64::MAX as u64 + 1));
    }
    #[test]
    fn compose_total_bound_checked_overflow() {
        assert_eq!(
            super::checked_total(9_999_999_999_999, 1).unwrap(),
            10_000_000_000_000
        );
        assert!(super::checked_total(10_000_000_000_000, 1).is_err());
        assert!(super::checked_total(u64::MAX, u64::MAX).is_err());
    }
}

#[cfg(test)]
#[path = "large_compose_wire_tests.rs"]
mod large_compose_wire_tests;
