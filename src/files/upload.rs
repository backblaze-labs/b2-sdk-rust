//! Single-request file uploads.
use crate::error::Error;
use crate::files::FilesClient;
use crate::transport::{BoxFuture, RequestBody};
use crate::types::{BucketId, file::FileVersion, upload::UploadUrlResponse};
use bytes::Bytes;
use futures_util::StreamExt;
use http::{HeaderValue, Request, header};
use sha1::{Digest, Sha1};
use std::sync::{Arc, Mutex};

/// Whole-file integrity status for a successful upload.
///
/// Per-part checksums do not by themselves establish a whole-file SHA-1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum UploadVerification {
    /// The complete file was validated against its SHA-1.
    Verified,
    /// No whole-file SHA-1 was available for verification.
    Unavailable,
}

/// A created file version together with its upload integrity status.
#[derive(Debug, Clone, PartialEq)]
pub struct UploadResult {
    version: FileVersion,
    verification: UploadVerification,
}

impl UploadResult {
    pub(super) fn new(version: FileVersion, verification: UploadVerification) -> Self {
        Self {
            version,
            verification,
        }
    }
    /// The version returned by B2.
    pub fn version(&self) -> &FileVersion {
        &self.version
    }
    /// Consume the result and return the version without local verification status.
    pub fn into_version(self) -> FileVersion {
        self.version
    }
    /// Whether the whole file was verified; multipart parts are always checked separately.
    ///
    /// ```
    /// # fn check(result: &b2_sdk::files::upload::UploadResult) {
    /// use b2_sdk::files::upload::UploadVerification;
    /// match result.whole_file_verification() {
    ///     UploadVerification::Verified => println!("whole file verified"),
    ///     UploadVerification::Unavailable => println!("whole-file verification unavailable"),
    ///     _ => println!("unrecognized verification status"),
    /// }
    /// # }
    /// ```
    pub fn whole_file_verification(&self) -> UploadVerification {
        self.verification
    }
}

impl std::ops::Deref for UploadResult {
    type Target = FileVersion;
    fn deref(&self) -> &Self::Target {
        &self.version
    }
}

/// A source that can open a bounded stream for each upload attempt.
///
/// A replayable source must return the same bytes on every open until the upload completes.
/// A supplied checksum must match the source bytes. Unknown-length sources are buffered in
/// bounded slabs; source read errors remain available through the returned error's source.
/// For known-length multipart uploads, `reopen` opts into prehashed, reread-on-retry parts.
/// Implement `range_source` as well when a part can be opened directly at its offset.
/// Known-length single-pass multipart sources retry buffered parts without reopening and use
/// trailing-hex SHA-1 on every attempt. A real finish digest can verify the streamed bytes
/// even when the SDK starts the upload without a whole-file SHA-1.
/// Single-pass uploads retain one part buffer at a time, regardless of configured part
/// concurrency. Oversized single-pass chunks that cross a part boundary spill to a temporary file.
/// Replayable uploads can keep the configured number of parts in flight without part buffers.
pub trait UploadBody: Send + Sync {
    /// Exact byte length, or `None` for an unknown-length source.
    fn len(&self) -> Option<u64>;
    /// Whether the source is empty when its length is known.
    fn is_empty(&self) -> Option<bool> {
        self.len().map(|length| length == 0)
    }
    /// Whether a new stream can replay the same bytes after a failure.
    fn replayable(&self) -> bool;
    /// Open a stream; open and read failures are returned to the caller.
    fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>>;
    /// Return an owned source that can open the same bytes for every part attempt.
    /// Single-pass sources use the default and keep one buffered part instead.
    fn reopen(&self) -> Option<Arc<dyn UploadBody>> {
        None
    }
    /// Return an owned source that can open multipart ranges directly.
    /// Sources using only `reopen` remain supported; their earlier bytes are skipped.
    fn range_source(&self) -> Option<Arc<dyn ReplayableSource>> {
        None
    }
    /// A precomputed content SHA-1, if available without consuming the stream.
    fn checksum(&self) -> Option<crate::types::Sha1Digest> {
        None
    }
}

/// An owned source that opens only the requested multipart byte range.
///
/// Each call must return the same bytes for that range until upload completes. The returned
/// stream must end after `length` bytes; a short or changed range fails the upload.
pub trait ReplayableSource: Send + Sync {
    /// Open a part at `offset` without reading and discarding earlier bytes.
    fn open_range(
        &self,
        offset: u64,
        length: u64,
    ) -> BoxFuture<'_, Result<RequestBody, std::io::Error>>;
}

struct TrackedUploadBody<'a, B> {
    body: &'a B,
    opened: Arc<std::sync::atomic::AtomicBool>,
}
impl<B: UploadBody> UploadBody for TrackedUploadBody<'_, B> {
    fn len(&self) -> Option<u64> {
        self.body.len()
    }
    fn replayable(&self) -> bool {
        self.body.replayable()
    }
    fn checksum(&self) -> Option<crate::types::Sha1Digest> {
        self.body.checksum()
    }
    fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        self.opened
            .store(true, std::sync::atomic::Ordering::Release);
        self.body.open()
    }
    fn reopen(&self) -> Option<Arc<dyn UploadBody>> {
        self.body.reopen()
    }
    fn range_source(&self) -> Option<Arc<dyn ReplayableSource>> {
        self.body.range_source()
    }
}

impl UploadBody for Bytes {
    fn len(&self) -> Option<u64> {
        Some(Bytes::len(self) as u64)
    }
    fn replayable(&self) -> bool {
        true
    }
    fn reopen(&self) -> Option<Arc<dyn UploadBody>> {
        Some(Arc::new(self.clone()))
    }
    fn range_source(&self) -> Option<Arc<dyn ReplayableSource>> {
        Some(Arc::new(self.clone()))
    }
    fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        let bytes = self.clone();
        Box::pin(async move {
            Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
        })
    }
    fn checksum(&self) -> Option<crate::types::Sha1Digest> {
        Some(crate::types::Sha1Digest(Sha1::digest(self).into()))
    }
}
impl ReplayableSource for Bytes {
    fn open_range(
        &self,
        offset: u64,
        length: u64,
    ) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        let bytes = self.clone();
        Box::pin(async move {
            let start = usize::try_from(offset).map_err(std::io::Error::other)?;
            let size = usize::try_from(length).map_err(std::io::Error::other)?;
            let end = start
                .checked_add(size)
                .filter(|end| *end <= bytes.len())
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "upload range exceeds source",
                    )
                })?;
            let part = bytes.slice(start..end);
            Ok(Box::pin(futures_util::stream::once(async move { Ok(part) })) as RequestBody)
        })
    }
}

/// A single-use upload source backed by a byte stream of unknown length.
///
/// The SDK reads the source once. Large uploads use bounded part buffers and may retain one
/// additional lookahead slab; stream chunks supplied by the caller remain owned by the caller's
/// stream and can be larger than a part. Without a supplied whole-file SHA-1, a matching
/// real finish digest yields `UploadVerification::Verified`; without a service digest,
/// verification is `UploadVerification::Unavailable`.
///
/// ```no_run
/// # async fn upload(client: &b2_sdk::Client, bucket: &b2_sdk::types::BucketId) -> Result<(), b2_sdk::Error> {
/// use b2_sdk::{UploadOptions, UploadStream};
/// use bytes::Bytes;
/// let chunks = futures_util::stream::iter(vec![Ok(Bytes::from_static(b"example"))]);
/// let result = client.files().upload(bucket, "example.txt", UploadStream::new(chunks), UploadOptions::default()).await?;
/// println!("{}", result.file_name);
/// # Ok(())
/// # }
/// ```
pub struct UploadStream {
    stream: Mutex<Option<RequestBody>>,
}
impl UploadStream {
    /// Wrap a stream of byte chunks and I/O errors without collecting it into memory.
    pub fn new<S>(stream: S) -> Self
    where
        S: futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
    {
        Self {
            stream: Mutex::new(Some(Box::pin(stream))),
        }
    }
}
impl std::fmt::Debug for UploadStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UploadStream(<stream>)")
    }
}
impl UploadBody for UploadStream {
    fn len(&self) -> Option<u64> {
        None
    }
    fn replayable(&self) -> bool {
        false
    }
    fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        Box::pin(async move {
            self.stream
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take()
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        "upload stream was already opened",
                    )
                })
        })
    }
}

/// A replayable file-backed upload source. The caller must keep the file unchanged until the
/// upload completes; each part attempt opens its range at the part offset.
#[derive(Debug, Clone)]
pub struct UploadFile {
    path: std::path::PathBuf,
    length: u64,
}
impl UploadFile {
    /// Read the current file length without buffering its contents.
    pub async fn open(path: impl AsRef<std::path::Path>) -> Result<Self, std::io::Error> {
        let path = path.as_ref().to_owned();
        let metadata = tokio::fs::metadata(&path).await?;
        if !metadata.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "upload source is not a file",
            ));
        }
        Ok(Self {
            path,
            length: metadata.len(),
        })
    }
}
impl UploadBody for UploadFile {
    fn len(&self) -> Option<u64> {
        Some(self.length)
    }
    fn replayable(&self) -> bool {
        true
    }
    fn reopen(&self) -> Option<Arc<dyn UploadBody>> {
        Some(Arc::new(self.clone()))
    }
    fn range_source(&self) -> Option<Arc<dyn ReplayableSource>> {
        Some(Arc::new(self.clone()))
    }
    fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        Box::pin(async move {
            use tokio::io::AsyncReadExt;
            let file = tokio::fs::File::open(&self.path).await?;
            let stream = futures_util::stream::try_unfold(file, |mut file| async move {
                let mut buffer = vec![0u8; 64 * 1024];
                let count = file.read(&mut buffer).await?;
                if count == 0 {
                    return Ok(None);
                }
                buffer.truncate(count);
                Ok(Some((Bytes::from(buffer), file)))
            });
            Ok(Box::pin(stream) as RequestBody)
        })
    }
}
impl ReplayableSource for UploadFile {
    fn open_range(
        &self,
        offset: u64,
        length: u64,
    ) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        Box::pin(async move {
            use tokio::io::AsyncSeekExt;
            let mut file = tokio::fs::File::open(&self.path).await?;
            file.seek(std::io::SeekFrom::Start(offset)).await?;
            let stream =
                futures_util::stream::try_unfold((file, length), |(mut file, left)| async move {
                    if left == 0 {
                        return Ok(None);
                    }
                    use tokio::io::AsyncReadExt;
                    let mut buffer = vec![0u8; left.min(64 * 1024) as usize];
                    let count = file.read(&mut buffer).await?;
                    if count == 0 {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "upload range shorter than expected",
                        ));
                    }
                    buffer.truncate(count);
                    Ok(Some((Bytes::from(buffer), (file, left - count as u64))))
                });
            Ok(Box::pin(stream) as RequestBody)
        })
    }
}

#[derive(Clone)]
struct StreamChecks {
    expected_checksum: Option<crate::types::Sha1Digest>,
    meter: Option<crate::progress::Meter>,
}

// Validate the source length and, when needed, append the SHA-1 of the source bytes.
fn checked_stream(
    stream: RequestBody,
    length: u64,
    append_hash: bool,
    read_error: Arc<Mutex<Option<std::io::Error>>>,
    completed: Arc<std::sync::atomic::AtomicBool>,
    checksum_mismatch: Arc<std::sync::atomic::AtomicBool>,
    checks: StreamChecks,
) -> RequestBody {
    let state = (stream, Sha1::new(), 0u64, length == 0 && !append_hash);
    Box::pin(futures_util::stream::unfold(
        state,
        move |(mut stream, mut hash, count, done)| {
            let read_error = read_error.clone();
            let completed = completed.clone();
            let checksum_mismatch = checksum_mismatch.clone();
            let checks = checks.clone();
            async move {
                if done {
                    return None;
                }
                match stream.next().await {
                    Some(Ok(chunk)) => {
                        let next = count.checked_add(chunk.len() as u64);
                        if next.is_none_or(|value| value > length) {
                            let error = std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                "upload body exceeds declared length",
                            );
                            let forwarded = std::io::Error::new(error.kind(), error.to_string());
                            *read_error
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(error);
                            return Some((Err(forwarded), (stream, hash, count, true)));
                        }
                        hash.update(&chunk);
                        let next = next.unwrap();
                        if !append_hash && next == length {
                            // Do not deliver the final bytes until EOF is observed: transports
                            // may stop polling as soon as Content-Length bytes are sent.
                            while let Some(extra) = stream.next().await {
                                let error = match extra {
                                    Ok(bytes) if bytes.is_empty() => continue,
                                    Ok(_) => std::io::Error::new(
                                        std::io::ErrorKind::InvalidData,
                                        "upload body exceeds declared length",
                                    ),
                                    Err(error) => error,
                                };
                                let forwarded =
                                    std::io::Error::new(error.kind(), error.to_string());
                                *read_error
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(error);
                                return Some((Err(forwarded), (stream, hash, next, true)));
                            }
                            completed.store(true, std::sync::atomic::Ordering::Release);
                        }
                        if let Some(meter) = &checks.meter {
                            meter.observe(next);
                        }
                        Some((
                            Ok(chunk),
                            (stream, hash, next, !append_hash && next == length),
                        ))
                    }
                    Some(Err(error)) => {
                        let forwarded = std::io::Error::new(error.kind(), error.to_string());
                        *read_error
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(error);
                        Some((Err(forwarded), (stream, hash, count, true)))
                    }
                    None if count != length => {
                        let error = std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "upload body shorter than declared length",
                        );
                        let forwarded = std::io::Error::new(error.kind(), error.to_string());
                        *read_error
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(error);
                        Some((Err(forwarded), (stream, hash, count, true)))
                    }
                    // Non-appending streams stop when they deliver the declared length.
                    None => {
                        let digest = crate::types::Sha1Digest(hash.clone().finalize().into());
                        if checks
                            .expected_checksum
                            .is_some_and(|expected| expected != digest)
                        {
                            checksum_mismatch.store(true, std::sync::atomic::Ordering::Release);
                            return Some((
                                Err(std::io::Error::new(
                                    std::io::ErrorKind::InvalidData,
                                    "upload checksum mismatch",
                                )),
                                (stream, hash, count, true),
                            ));
                        }
                        let digest = digest.to_string();
                        completed.store(true, std::sync::atomic::Ordering::Release);
                        Some((Ok(Bytes::from(digest)), (stream, hash, count, true)))
                    }
                }
            }
        },
    ))
}

#[derive(Debug, Clone, Copy, Default)]
struct CleanupState {
    pending: usize,
    failed: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct CleanupTracker(std::sync::Arc<tokio::sync::watch::Sender<CleanupState>>);
impl Default for CleanupTracker {
    fn default() -> Self {
        let (sender, _) = tokio::sync::watch::channel(CleanupState::default());
        Self(std::sync::Arc::new(sender))
    }
}
impl CleanupTracker {
    pub(super) fn start(&self) -> CleanupCompletion {
        self.0.send_modify(|state| state.pending += 1);
        CleanupCompletion {
            tracker: self.clone(),
            failed: true,
        }
    }
    pub(crate) async fn wait(&self) -> bool {
        let mut receiver = self.0.subscribe();
        loop {
            let state = *receiver.borrow_and_update();
            if state.pending == 0 {
                return state.failed;
            }
            if receiver.changed().await.is_err() {
                return true;
            }
        }
    }
}

pub(super) struct CleanupCompletion {
    tracker: CleanupTracker,
    failed: bool,
}
impl CleanupCompletion {
    pub(super) fn complete(mut self, failed: bool) {
        self.failed = failed;
    }
}
impl Drop for CleanupCompletion {
    fn drop(&mut self) {
        self.tracker.0.send_modify(|state| {
            state.pending -= 1;
            state.failed |= self.failed;
        });
    }
}

/// Options for a file upload. `Debug` redacts file info, including SSE-C key labels.
#[derive(Clone)]
#[non_exhaustive]
pub struct UploadOptions {
    pub(super) content_type: String,
    pub(super) content_type_explicit: bool,
    pub(super) file_info: Vec<(String, String)>,
    pub(super) customer_key: Option<crate::encryption::SseCustomerKey>,
    pub(super) sse_b2: bool,
    pub(super) file_retention: Option<crate::files::retention::FileRetention>,
    pub(super) legal_hold: Option<crate::types::LegalHold>,
    pub(super) whole_file_sha1: Option<crate::types::Sha1Digest>,
    pub(super) part_size: Option<u64>,
    pub(super) concurrency: usize,
    pub(super) resume: bool,
    pub(super) progress_callback: Option<crate::progress::Callback>,
    pub(super) progress_meter: Option<crate::progress::Meter>,
    pub(super) cleanup_tracker: Option<CleanupTracker>,
    pub(super) cancel_signal: Option<tokio::sync::watch::Receiver<bool>>,
}
impl Default for UploadOptions {
    fn default() -> Self {
        Self {
            content_type: "b2/x-auto".into(),
            content_type_explicit: false,
            file_info: Vec::new(),
            customer_key: None,
            sse_b2: false,
            file_retention: None,
            legal_hold: None,
            whole_file_sha1: None,
            part_size: None,
            concurrency: 4,
            resume: false,
            progress_callback: None,
            progress_meter: None,
            cleanup_tracker: None,
            cancel_signal: None,
        }
    }
}
impl UploadOptions {
    pub(crate) fn cleanup_tracker(mut self, tracker: CleanupTracker) -> Self {
        self.cleanup_tracker = Some(tracker);
        self
    }
    pub(crate) fn cancel_signal(mut self, signal: tokio::sync::watch::Receiver<bool>) -> Self {
        self.cancel_signal = Some(signal);
        self
    }
    /// Attach an optional per-transfer progress callback. `total` is `None` when unknown.
    /// Updates may coalesce. A terminal callback also occurs on error and does not imply success;
    /// inspect the upload result. Callback panics are caught when panics unwind and disable future callbacks, including terminal delivery.
    /// The process panic hook may still run; forced cancellation delivers the terminal callback asynchronously.
    ///
    /// ```
    /// use b2_sdk::UploadOptions;
    /// let options = UploadOptions::default().with_progress(|done, total| { let _ = (done, total); });
    /// # let _ = options;
    /// ```
    ///
    /// ```
    /// # use b2_sdk::files::upload::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: UploadOptions, callback: impl Fn(u64, Option<u64>) + Send + Sync + 'static) {
    /// let options = options.with_progress(callback);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_progress(
        mut self,
        callback: impl Fn(u64, Option<u64>) + Send + Sync + 'static,
    ) -> Self {
        self.progress_callback = Some(crate::progress::Callback::new(callback));
        self
    }
    /// Add one custom file-information entry.
    ///
    /// At most ten entries are accepted. Names must be nonempty and distinct ignoring ASCII case;
    /// names and values are percent-encoded for the upload headers. `large_file_sha1` is
    /// reserved for the SDK and cannot be set through this method. A multipart upload with a
    /// whole-file SHA-1 accepts at most nine custom entries because the checksum occupies one slot.
    /// An SSE-C key ID occupies one of the ten entries, leaving nine custom entries (eight when
    /// a whole-file SHA-1 is also recorded). Its encoded name and value count toward the
    /// 2,048-byte secure-header limit. Without SSE-C, `sse_c_key_id` is ordinary file info.
    /// With an SSE-C key, supplying that name requires an ID attached via
    /// [`SseCustomerKey::with_key_id`](crate::encryption::SseCustomerKey::with_key_id), and the
    /// value must match the attached ID; otherwise the upload fails before any request.
    /// Encoded name and metadata headers together must fit 2,048 bytes, allowing for
    /// bucket-default encryption or Object Lock. Invalid options fail before any request.
    ///
    /// ```
    /// # use b2_sdk::files::upload::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: UploadOptions, name: impl Into<String>, value: impl Into<String>) {
    /// let options = options.with_file_info(name, value);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_file_info(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.file_info.push((name.into(), value.into()));
        self
    }
    /// Encrypt this version with a customer-managed SSE-C key. A key ID consumes one file-info
    /// entry and contributes to the secure-header byte limit.
    ///
    /// ```
    /// # use b2_sdk::files::upload::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: UploadOptions, key: b2_sdk::encryption::SseCustomerKey) {
    /// let options = options.with_customer_key(key);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_customer_key(mut self, key: crate::encryption::SseCustomerKey) -> Self {
        self.customer_key = Some(key);
        self
    }
    /// Request Backblaze-managed AES256 encryption for this upload.
    /// Omission inherits the bucket default; it does not disable encryption.
    ///
    /// ```
    /// # use b2_sdk::files::upload::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: UploadOptions) {
    /// let options = options.with_sse_b2();
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_sse_b2(mut self) -> Self {
        self.sse_b2 = true;
        self
    }
    /// Request a typed server-side encryption mode for this upload.
    ///
    /// ```
    /// # use b2_sdk::files::upload::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: UploadOptions, request: impl Into<b2_sdk::encryption::EncryptionRequest>) {
    /// let options = options.with_encryption(request);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_encryption(self, request: impl Into<crate::encryption::EncryptionRequest>) -> Self {
        match request.into() {
            crate::encryption::EncryptionRequest::SseB2 => self.with_sse_b2(),
            crate::encryption::EncryptionRequest::SseC(key) => self.with_customer_key(key),
        }
    }
    /// Set the multipart part size and single-request threshold, in bytes.
    ///
    /// The allowed range is 5,000,000 through 5,000,000,000 bytes inclusive.
    /// Invalid values are rejected before making an upload request. If unset, the
    /// account's recommended part size is used.
    ///
    /// ```
    /// # use b2_sdk::files::upload::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: UploadOptions, bytes: u64) {
    /// let options = options.with_part_size(bytes);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_part_size(mut self, bytes: u64) -> Self {
        self.part_size = Some(bytes);
        self
    }
    /// Reuse compatible parts of an unfinished large upload, if one exists.
    ///
    /// Small uploads ignore this option. If no unfinished upload matches, upload starts normally.
    /// Resuming an existing upload requires a known-length, replayable body: the SDK verifies
    /// listed parts in a bounded-memory pass, then reopens the body to upload missing parts.
    /// SSE-C requires the original key and its stable caller-assigned key ID. A failed or dropped
    /// known-length replayable upload remains unfinished and can incur storage charges until completed
    /// or cancelled. A fresh upload from a non-replayable or unknown-length source cannot be
    /// resumed, so the SDK cancels it after failures that leave it unfinished. If cancellation
    /// fails, the error identifies the unfinished file. After B2 acknowledges finish, the SDK
    /// reconciles unusable response metadata without cancelling the possibly committed upload.
    /// On future drop, cancellation is best effort and depends on the runtime remaining alive.
    /// For a resumed upload, a matching whole-file SHA-1 digest from B2 reports
    /// `UploadVerification::Verified` regardless of start metadata. Metadata alone leaves
    /// whole-file verification `UploadVerification::Unavailable`, even though each reused
    /// and uploaded part is checked.
    ///
    /// ```
    /// # use b2_sdk::files::upload::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: UploadOptions, enabled: bool) {
    /// let options = options.with_resume(enabled);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_resume(mut self, enabled: bool) -> Self {
        self.resume = enabled;
        self
    }
    /// Set the maximum number of multipart uploads in flight (default 4).
    ///
    /// Values must be between 1 and 32 inclusive; invalid values are rejected before upload
    /// requests. Each in-flight part may require one part-size buffer; an unknown-length
    /// source may additionally retain one lookahead slab while selecting the upload path.
    /// Caller-provided stream chunks are retained until consumed; if a source yields chunks
    /// larger than a part, their memory is additional to the SDK's part buffers.
    ///
    /// ```
    /// # use b2_sdk::files::upload::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: UploadOptions, limit: usize) {
    /// let options = options.with_concurrency(limit);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_concurrency(mut self, limit: usize) -> Self {
        self.concurrency = limit;
        self
    }
    /// Supply a whole-file SHA-1 to verify and record for multipart uploads.
    ///
    /// ```
    /// # use b2_sdk::files::upload::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: UploadOptions, checksum: b2_sdk::types::Sha1Digest) {
    /// let options = options.with_whole_file_sha1(checksum);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_whole_file_sha1(mut self, checksum: crate::types::Sha1Digest) -> Self {
        self.whole_file_sha1 = Some(checksum);
        self
    }
    /// Set retention on the created file version. B2 validates that the timestamp is in the future.
    ///
    /// ```
    /// # use b2_sdk::files::upload::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: UploadOptions, retention: b2_sdk::files::retention::FileRetention) {
    /// let options = options.with_retention(retention);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_retention(mut self, retention: crate::files::retention::FileRetention) -> Self {
        self.file_retention = Some(retention);
        self
    }
    /// Set the created version's legal hold state.
    ///
    /// ```
    /// # use b2_sdk::files::upload::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: UploadOptions, hold: b2_sdk::types::LegalHold) {
    /// let options = options.with_legal_hold(hold);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_legal_hold(mut self, hold: crate::types::LegalHold) -> Self {
        self.legal_hold = Some(hold);
        self
    }
    /// Set the content type stored with the object.
    ///
    /// ```
    /// # use b2_sdk::files::upload::*;
    /// # use b2_sdk::{types::*, encryption::SseCustomerKey, transport::HttpTransport, auth::SessionStore}; use std::{sync::Arc, time::Duration};
    /// # fn configure(options: UploadOptions, value: impl Into<String>) {
    /// let options = options.with_content_type(value);
    /// # let _ = options;
    /// # }
    /// ```
    pub fn with_content_type(mut self, value: impl Into<String>) -> Self {
        self.content_type = value.into();
        self.content_type_explicit = true;
        self
    }
}

impl UploadOptions {
    pub(super) fn retention_wire(&self) -> Result<Option<(&str, i64)>, Error> {
        let Some(retention) = &self.file_retention else {
            return Ok(None);
        };
        if matches!(retention.mode, crate::types::RetentionMode::Unknown(_)) {
            return Err(Error::invalid_config("unknown retention mode"));
        }
        let duration = retention
            .retain_until
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Error::invalid_config("retention precedes Unix epoch"))?;
        let millis = i64::try_from(duration.as_millis())
            .map_err(|_| Error::invalid_config("retention timestamp overflows"))?;
        Ok(Some((retention.mode.as_str(), millis)))
    }
    pub(super) fn headers(&self, encoded_name: &str) -> Result<http::HeaderMap, Error> {
        if self.file_info.len() > 10 {
            return Err(Error::invalid_config("too many file information entries"));
        }
        HeaderValue::from_str(&self.content_type)
            .map_err(|_| Error::invalid_config("invalid upload content type"))?;
        let mut size = "X-Bz-File-Name".len() + encoded_name.len();
        let mut headers = http::HeaderMap::new();
        if self.sse_b2 && self.customer_key.is_some() {
            return Err(Error::invalid_config("SSE-B2 and SSE-C cannot be combined"));
        }
        if self.sse_b2 {
            headers.insert(
                "x-bz-server-side-encryption",
                HeaderValue::from_static("AES256"),
            );
        }
        for (name, value) in &self.file_info {
            if name.is_empty() {
                return Err(Error::invalid_config("empty file information name"));
            }
            let header_name = format!("x-bz-info-{}", crate::codec::encode_info(name));
            let header_name = http::header::HeaderName::from_bytes(header_name.as_bytes())
                .map_err(|_| Error::invalid_config("invalid file information name"))?;
            if headers.contains_key(&header_name) {
                return Err(Error::invalid_config("duplicate file information name"));
            }
            let value = crate::codec::encode_info(value);
            size = size
                .checked_add(header_name.as_str().len() + value.len())
                .ok_or_else(|| Error::invalid_config("file information too large"))?;
            headers.insert(
                header_name,
                HeaderValue::from_str(&value)
                    .map_err(|_| Error::invalid_config("invalid file information value"))?,
            );
        }
        if size > 2048 {
            return Err(Error::invalid_config("file information too large"));
        }
        if let Some(key) = &self.customer_key {
            headers.extend(key.headers()?);
        }
        if let Some((mode, millis)) = self.retention_wire()? {
            headers.insert(
                "x-bz-file-retention-mode",
                HeaderValue::from_str(mode)
                    .map_err(|_| Error::invalid_config("invalid retention mode"))?,
            );
            headers.insert(
                "x-bz-file-retention-retain-until-timestamp",
                HeaderValue::from_str(&millis.to_string())
                    .map_err(|_| Error::invalid_config("invalid retention timestamp"))?,
            );
        }
        if let Some(hold) = &self.legal_hold {
            if matches!(hold, crate::types::LegalHold::Unknown(_)) {
                return Err(Error::invalid_config("unknown legal hold"));
            }
            headers.insert(
                "x-bz-file-legal-hold",
                HeaderValue::from_str(hold.as_str())
                    .map_err(|_| Error::invalid_config("invalid legal hold"))?,
            );
        }
        Ok(headers)
    }
}

impl FilesClient {
    /// Upload a body as one file version, using multipart for sources above the session's
    /// recommended part size and bounded buffering for sources with unknown length. Multipart
    /// and unknown-length uploads reject part sizes larger than the platform can address.
    /// Successful single-request uploads are verified by B2. Multipart uploads compare the
    /// complete source to a supplied or precomputed digest; without one, verification is
    /// unavailable even though every part is checked. A mismatch returns an error.
    /// For known-length single-pass multipart uploads, the SDK reads the source once, omits an
    /// unavailable whole-file SHA-1, and can retry buffered parts without reopening the source.
    /// In-flight buffers are bounded by the configured concurrency and part size, in addition
    /// to caller-provided chunks. If multipart cleanup fails or times out, the returned error
    /// identifies the unfinished file so the caller can call [`FilesClient::cancel_large_file`].
    ///
    /// A replayable single-request upload may be retried after a response is lost or its outcome
    /// is unknown. If the earlier attempt succeeded, the retry may leave an extra stored version.
    /// The returned file ID identifies the successful retry's version. To detect and clean up
    /// duplicates, list file versions by name and delete the extra versions.
    pub async fn upload<B: UploadBody>(
        &self,
        bucket: &BucketId,
        name: &str,
        body: B,
        mut options: UploadOptions,
    ) -> Result<UploadResult, Error> {
        let total = body.len();
        let mut guard =
            crate::progress::ProgressGuard::optional(options.progress_callback.take(), total)?;
        if let Some(guard) = &guard {
            options.progress_meter = Some(crate::progress::Meter::new(guard.reporter()));
        }
        let replayable = body.replayable();
        let opened = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let tracked = TrackedUploadBody {
            body: &body,
            opened: opened.clone(),
        };
        let result = self
            .upload_inner(bucket, name, tracked, options)
            .await
            .map_err(|error| {
                if !replayable
                    && opened.load(std::sync::atomic::Ordering::Acquire)
                    && error.is_retryable()
                {
                    Error::non_replayable_upload(error)
                } else {
                    error
                }
            });
        if let Some(guard) = &mut guard {
            guard.finish().await;
        }
        result
    }

    async fn upload_inner<B: UploadBody>(
        &self,
        bucket: &BucketId,
        name: &str,
        body: B,
        mut options: UploadOptions,
    ) -> Result<UploadResult, Error> {
        let id = options.customer_key.as_ref().and_then(|key| key.key_id());
        let supplied: Vec<_> = options
            .file_info
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("sse_c_key_id"))
            .collect();
        if supplied.len() > 1
            || (options.customer_key.is_some()
                && supplied
                    .first()
                    .is_some_and(|(_, value)| Some(value.as_str()) != id))
        {
            return Err(Error::invalid_config("conflicting SSE-C key ID metadata"));
        }
        if let Some(id) = id {
            options
                .file_info
                .retain(|(name, _)| !name.eq_ignore_ascii_case("sse_c_key_id"));
            options
                .file_info
                .push(("sse_c_key_id".into(), id.to_owned()));
        }
        if !(1..=32).contains(&options.concurrency) {
            return Err(Error::invalid_config(
                "concurrency must be between 1 and 32",
            ));
        }
        let part_size = options
            .part_size
            .unwrap_or_else(|| self.client.recommended_part_size());
        if !(5_000_000..=5_000_000_000).contains(&part_size) {
            return Err(Error::invalid_config(
                "part size must be between 5 MB and 5 GB",
            ));
        }
        if options
            .file_info
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case("large_file_sha1"))
        {
            return Err(Error::invalid_config(
                "large_file_sha1 is managed by the SDK",
            ));
        }
        if let Some(expected) = options.whole_file_sha1
            && let Some(actual) = body.checksum()
            && expected != actual
        {
            return Err(Error::checksum_mismatch(
                "upload source checksum did not match",
            ));
        }
        let encoded = crate::codec::encode_file_name(name)
            .map_err(|_| Error::invalid_config("invalid file name"))?;
        let headers = options.headers(&encoded)?;
        let Some(length) = body.len() else {
            return self.upload_unknown(bucket, name, &body, options).await;
        };
        if length > part_size {
            return self
                .upload_large(bucket, name, &body, options, length)
                .await;
        }
        let (policy, sleeper, seed) = self.client.upload_retry_settings();
        let mut policy = *policy;
        if !body.replayable() {
            policy.transfer_tries = 1;
        }
        let mut first_url = true;
        crate::retry::run_upload(
            &policy,
            sleeper,
            seed,
            || {
                let cached = if first_url && body.replayable() {
                    self.client.take_upload_url(bucket)
                } else {
                    None
                };
                first_url = false;
                async move {
                    match cached {
                        Some(endpoint) => Ok(endpoint),
                        None => self.fetch_upload_endpoint(bucket).await,
                    }
                }
            },
            |endpoint, _| {
                let encoded = &encoded;
                let body = &body;
                let options = &options;
                let headers = &headers;
                async move {
                    let result = self
                        .upload_attempt(endpoint.clone(), encoded, body, options, headers, length)
                        .await;
                    if result.is_ok() {
                        self.client.return_upload_url(bucket, endpoint);
                    }
                    result
                }
            },
        )
        .await
        .map(|version| UploadResult::new(version, UploadVerification::Verified))
    }

    async fn fetch_upload_endpoint(&self, bucket: &BucketId) -> Result<UploadUrlResponse, Error> {
        let json = serde_json::json!({"bucketId": bucket}).to_string();
        let response = self
            .client
            .send_api("b2_get_upload_url", Bytes::from(json))
            .await
            .map_err(|error| self.client.upload_operation_error(error, None))?;
        if !response.status().is_success() {
            return Err(self
                .client
                .upload_response_error(&response, &[], None, false));
        }
        let endpoint: UploadUrlResponse = serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("invalid upload endpoint response"))?;
        if endpoint.bucket_id != *bucket {
            return Err(Error::serialization(
                "upload endpoint bucket ID does not match the requested bucket",
            ));
        }
        self.client.validate_upload_url(&endpoint.upload_url)?;
        Ok(endpoint)
    }

    async fn upload_attempt<B: UploadBody>(
        &self,
        endpoint: UploadUrlResponse,
        encoded: &str,
        body: &B,
        options: &UploadOptions,
        headers: &http::HeaderMap,
        length: u64,
    ) -> Result<FileVersion, Error> {
        let mut token = HeaderValue::from_str(endpoint.authorization_token.expose())
            .map_err(|_| Error::invalid_config("invalid upload authorization token"))?;
        token.set_sensitive(true);
        let checksum = body.checksum();
        let append_hash = checksum.is_none();
        let content_length = length
            .checked_add(if append_hash { 40 } else { 0 })
            .ok_or_else(|| Error::invalid_config("upload length overflow"))?;
        let checksum_header =
            checksum.map_or_else(|| "hex_digits_at_end".to_owned(), |value| value.to_string());
        let mut source = body.open().await.map_err(|error| {
            Error::stream_io("opening upload body failed").with_source(Box::new(error))
        })?;
        // A zero-length HTTP body might never be polled, so validate EOF before sending.
        if length == 0 && !append_hash {
            while let Some(chunk) = source.next().await {
                let chunk = chunk.map_err(|error| {
                    Error::stream_io("reading upload body failed").with_source(Box::new(error))
                })?;
                if !chunk.is_empty() {
                    return Err(Error::stream_io("upload body exceeds declared length"));
                }
            }
        }
        let read_error = Arc::new(Mutex::new(None));
        let completed = Arc::new(std::sync::atomic::AtomicBool::new(
            length == 0 && !append_hash,
        ));
        let checksum_mismatch = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stream = checked_stream(
            source,
            length,
            append_hash,
            read_error.clone(),
            completed.clone(),
            checksum_mismatch.clone(),
            StreamChecks {
                expected_checksum: options.whole_file_sha1,
                meter: options.progress_meter.clone(),
            },
        );
        let mut builder = Request::post(&endpoint.upload_url)
            .header(header::AUTHORIZATION, token)
            .header(header::CONTENT_TYPE, &options.content_type)
            .header(header::CONTENT_LENGTH, content_length)
            .header("x-bz-file-name", encoded)
            .header("x-bz-content-sha1", checksum_header);
        for (name, value) in headers {
            builder = builder.header(name, value);
        }
        let request = builder
            .body(stream)
            .map_err(|_| Error::invalid_config("invalid upload request"))?;
        let response = self.client.execute_upload(request).await;
        let source_error = read_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if checksum_mismatch.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Error::checksum_mismatch(
                "upload source checksum did not match",
            ));
        }
        if let Some(error) = source_error {
            return Err(Error::stream_io("reading upload body failed").with_source(Box::new(error)));
        }
        let response = response?;
        if !response.status().is_success() {
            return Err(self.client.upload_response_error(
                &response,
                &[endpoint.authorization_token.expose(), &endpoint.upload_url],
                Some(headers),
                true,
            ));
        }
        if !completed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Error::stream_io(
                "upload response arrived before the body was consumed",
            ));
        }
        let version: FileVersion = serde_json::from_slice(response.body())
            .map_err(|_| Error::serialization("invalid upload response"))?;
        if version.content_length != length {
            return Err(Error::serialization(
                "upload response content length does not match the uploaded length",
            ));
        }
        Ok(version)
    }
}

impl std::fmt::Debug for UploadOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UploadOptions")
            .field("content_type", &self.content_type)
            .field("content_type_explicit", &self.content_type_explicit)
            .field("file_info", &"[REDACTED]")
            .field("customer_key", &self.customer_key)
            .field("sse_b2", &self.sse_b2)
            .field("file_retention", &self.file_retention)
            .field("legal_hold", &self.legal_hold)
            .field("whole_file_sha1", &self.whole_file_sha1)
            .field("part_size", &self.part_size)
            .field("concurrency", &self.concurrency)
            .field("resume", &self.resume)
            .field("progress_callback", &self.progress_callback)
            .field("progress_meter", &self.progress_meter)
            .field("cleanup_tracker", &self.cleanup_tracker)
            .field("cancel_signal", &self.cancel_signal)
            .finish()
    }
}

#[cfg(test)]
#[path = "upload_replay_tests.rs"]
mod replay_tests;
