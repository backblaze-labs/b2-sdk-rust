//! Streaming file downloads by name.
use crate::client::Client;
use crate::error::Error;
use crate::files::FilesClient;
use crate::transport::ResponseBody;
use crate::types::{BucketName, FileId};
use bytes::Bytes;
use futures_util::Stream;
use sha1::{Digest, Sha1};
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

/// Options for a file download.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct DownloadOptions {
    offset: i64,
    length: i64,
    sse_customer_key: Option<crate::encryption::SseCustomerKey>,
    allow_resume: bool,
    attempt_budget: u32,
    progress_callback: Option<crate::progress::Callback>,
}
impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            offset: 0,
            length: -1,
            sse_customer_key: None,
            allow_resume: true,
            attempt_budget: 20,
            progress_callback: None,
        }
    }
}
impl DownloadOptions {
    /// Attach an optional progress callback. The total is `-1` until it can be determined.
    /// Updates can coalesce, and a terminal callback does not imply a successful transfer;
    /// inspect the returned result. Callback panics are caught when panics unwind and disable future callbacks, including terminal delivery.
    /// The process panic hook may still run; forced cancellation delivers the terminal callback asynchronously.
    pub fn progress(mut self, callback: impl Fn(u64, i64) + Send + Sync + 'static) -> Self {
        self.progress_callback = Some(crate::progress::Callback::new(callback));
        self
    }
    /// Supply the customer-managed key for an SSE-C encrypted object.
    pub fn sse_customer_key(mut self, key: crate::encryption::SseCustomerKey) -> Self {
        self.sse_customer_key = Some(key);
        self
    }

    pub(crate) fn without_resume(mut self) -> Self {
        self.allow_resume = false;
        self
    }
    pub(crate) fn attempt_budget(mut self, budget: u32) -> Self {
        self.attempt_budget = budget;
        self
    }

    /// Select an offset and length; zero returns no bytes and a negative length means the remainder.
    /// Download operations reject a negative offset with `InvalidConfig`,
    /// including when the length is zero; this builder does not validate it.
    /// A 416 response to the first request yields an empty stream with verification unavailable
    /// only if the request sent a `Range` header. For a whole-object request, 416 is an error.
    pub fn range(mut self, offset: i64, length: i64) -> Self {
        self.offset = offset;
        self.length = length;
        self
    }
}

/// A server response did not match the requested byte range.
#[derive(Debug)]
pub struct InvalidRangeResponse {
    message: String,
}
impl std::fmt::Display for InvalidRangeResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for InvalidRangeResponse {}

fn decimal(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

pub(crate) fn range_error(offset: u64, reason: &str) -> Error {
    let message = format!("GET range at offset {offset}: {reason}");
    Error::stream_io(message.clone()).with_source(Box::new(InvalidRangeResponse { message }))
}

/// Validate the status and range headers before allowing response bytes to be read.
pub(crate) fn validate_range_reply(
    status: http::StatusCode,
    headers: &http::HeaderMap,
    offset: u64,
    requested: Option<u64>,
) -> Result<u64, Error> {
    let length = headers
        .get(http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(decimal)
        .ok_or_else(|| range_error(offset, "missing or invalid Content-Length"))?;
    if status == http::StatusCode::OK {
        if offset != 0 || requested.is_some_and(|limit| length > limit) {
            return Err(range_error(offset, "invalid 200 Content-Length or offset"));
        }
        return Ok(length);
    }
    if status != http::StatusCode::PARTIAL_CONTENT {
        return Err(range_error(offset, "expected 206"));
    }
    let raw = headers
        .get(http::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| range_error(offset, "missing Content-Range"))?;
    let (span, total) = raw
        .strip_prefix("bytes ")
        .and_then(|v| v.split_once('/'))
        .ok_or_else(|| range_error(offset, "invalid Content-Range"))?;
    let (start, end) = span
        .split_once('-')
        .ok_or_else(|| range_error(offset, "invalid Content-Range"))?;
    let (start, end, total) = (decimal(start), decimal(end), decimal(total));
    let (start, end, total) = match (start, end, total) {
        (Some(a), Some(b), Some(c)) => (a, b, c),
        _ => return Err(range_error(offset, "invalid Content-Range")),
    };
    if start != offset || end < start || total <= end {
        return Err(range_error(offset, "invalid Content-Range bounds"));
    }
    let available = total - start;
    let expected = requested.map_or(available, |value| value.min(available));
    if end - start + 1 != expected || length != expected {
        return Err(range_error(
            offset,
            "Content-Range and Content-Length do not match requested range",
        ));
    }
    Ok(length)
}

/// Metadata available before response bytes are read.
#[derive(Clone)]
#[non_exhaustive]
pub struct DownloadMetadata {
    /// Content length in bytes.
    pub content_length: u64,
    /// File ID when the service supplied one.
    pub file_id: Option<FileId>,
    /// Response content type when supplied.
    pub content_type: Option<String>,
    /// Full-file checksum reported by the service, if present. The `unverified:` prefix is removed and hexadecimal digits are lowercased.
    pub content_sha1: Option<String>,
    /// Percent-decoded custom file metadata.
    pub file_info: std::collections::BTreeMap<String, String>,
}

impl std::fmt::Debug for DownloadMetadata {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DownloadMetadata")
            .field("content_length", &self.content_length)
            .field("file_id", &self.file_id.as_ref().map(|_| "[REDACTED]"))
            .field(
                "content_type",
                &self.content_type.as_ref().map(|_| "[OMITTED]"),
            )
            .field(
                "content_sha1",
                &self.content_sha1.as_ref().map(|_| "[OMITTED]"),
            )
            .field("file_info", &"[OMITTED]")
            .finish()
    }
}

/// Whether a completed read has a verified checksum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Verification {
    /// Reading has not completed.
    Pending,
    /// A complete object matched its expected SHA-1.
    Verified,
    /// A partial read or a missing digest cannot be verified.
    Unavailable,
    /// The completed object's checksum did not match.
    Failed,
}

type ResumeFuture =
    Pin<Box<dyn Future<Output = (Result<http::Response<ResponseBody>, Error>, u32)> + Send>>;

/// A streaming response and its metadata.
///
/// For a whole object with a usable SHA-1, the checksum is verified before returning
/// the final chunk (during setup for an empty object). On mismatch, the reader
/// returns an error in place of that chunk. Discard any bytes already read.
pub struct DownloadReader {
    metadata: DownloadMetadata,
    body: ResponseBody,
    remaining: Option<u64>,
    expected_sha1: Option<String>,
    full_object: bool,
    hasher: Sha1,
    verification: Verification,
    finished: bool,
    client: Option<Client>,
    resume_id: Option<FileId>,
    sse_headers: Option<http::HeaderMap>,
    start_offset: u64,
    object_total: Option<u64>,
    transferred: u64,
    bounded: bool,
    attempts: u32,
    allow_resume: bool,
    resume: Option<ResumeFuture>,
    read_buffer: Bytes,
    progress: Option<crate::progress::ProgressGuard>,
    progress_finish: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    progress_terminal: Option<Option<Result<Bytes, Error>>>,
}
impl DownloadReader {
    /// Return the response metadata.
    pub fn metadata(&self) -> &DownloadMetadata {
        &self.metadata
    }
    pub(crate) fn object_total(&self) -> Option<u64> {
        self.object_total
    }
    pub(crate) fn attempts(&self) -> u32 {
        self.attempts
    }
    // The parallel stream verifies the complete object in emission order.
    pub(crate) fn defer_verification(&mut self) {
        self.full_object = false;
        self.expected_sha1 = None;
    }
    /// Report whether checksum verification has completed.
    pub fn verification(&self) -> Verification {
        self.verification
    }
    fn start_resume(&mut self, original: Error) -> Result<(), Error> {
        if !self.allow_resume {
            return Err(original);
        }
        let Some(id) = self.resume_id.as_ref() else {
            return Err(original);
        };
        let Some(client) = self.client.clone() else {
            return Err(original);
        };
        if self.attempts >= 20 {
            return Err(original);
        }
        let start = self
            .start_offset
            .checked_add(self.transferred)
            .ok_or_else(|| Error::invalid_config("download offset overflows"))?;
        let remaining = self.remaining.unwrap_or(0);
        let range = if self.bounded {
            let end = start
                .checked_add(remaining.saturating_sub(1))
                .ok_or_else(|| Error::invalid_config("download range overflows"))?;
            format!("bytes={start}-{end}")
        } else {
            format!("bytes={start}-")
        };
        let path = format!(
            "/b2api/v4/b2_download_file_by_id?fileId={}",
            crate::codec::encode_info(id.as_str()).replace("%20", "+")
        );
        let requested = self.bounded.then_some(remaining);
        let budget = 20 - self.attempts;
        let failed_attempt = self.attempts;
        let object_total = self.object_total;
        let sse_headers = self.sse_headers.clone();
        self.resume = Some(Box::pin(async move {
            client.download_retry_delay(failed_attempt).await;
            let (result, used) = client
                .download_with_retry(&path, Some(&range), budget, sse_headers.as_ref())
                .await;
            let result = match result {
                Ok(response) if !response.status().is_success() => Err(client
                    .download_error(response, &path, sse_headers.as_ref())
                    .await),
                other => other,
            };
            let result = result.and_then(|response| {
                let resumed_length =
                    validate_range_reply(response.status(), response.headers(), start, requested)?;
                let resumed_total = if response.status() == http::StatusCode::OK {
                    Some(resumed_length)
                } else {
                    response
                        .headers()
                        .get(http::header::CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.rsplit_once('/'))
                        .and_then(|(_, value)| decimal(value))
                };
                if resumed_total != object_total {
                    return Err(range_error(start, "object total changed during download"));
                }
                Ok(response)
            });
            (result, used)
        }));
        Ok(())
    }

    fn finish(&mut self) -> Result<(), Error> {
        self.finished = true;
        if self.remaining != Some(0) {
            self.verification = Verification::Unavailable;
            return Err(Error::stream_io("download ended before Content-Length"));
        }
        if self.full_object
            && let Some(expected) = &self.expected_sha1
        {
            let digest = self.hasher.clone().finalize();
            let actual: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            if actual != *expected {
                self.verification = Verification::Failed;
                return Err(Error::checksum_mismatch("download SHA-1 mismatch"));
            }
            self.verification = Verification::Verified;
            return Ok(());
        }
        self.verification = Verification::Unavailable;
        Ok(())
    }
}
impl DownloadReader {
    fn poll_unmetered(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, Error>>> {
        loop {
            if !self.read_buffer.is_empty() {
                let buffered = std::mem::take(&mut self.read_buffer);
                return Poll::Ready(Some(Ok(buffered)));
            }
            if self.finished {
                return Poll::Ready(None);
            }
            if let Some(resume) = &mut self.resume {
                match resume.as_mut().poll(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready((Ok(response), used)) => {
                        self.attempts += used;
                        self.resume = None;
                        self.body = response.into_body();
                        continue;
                    }
                    Poll::Ready((Err(error), used)) => {
                        self.attempts += used;
                        self.resume = None;
                        self.finished = true;
                        self.verification = Verification::Unavailable;
                        return Poll::Ready(Some(Err(error)));
                    }
                }
            }
            if self.remaining == Some(0) {
                return Poll::Ready(self.finish().err().map(Err));
            }
            match self.body.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => {
                    let n = self
                        .remaining
                        .map_or(chunk.len(), |left| (left.min(chunk.len() as u64)) as usize);
                    if let Some(left) = &mut self.remaining {
                        *left -= n as u64;
                    }
                    self.transferred += n as u64;
                    self.hasher.update(&chunk[..n]);
                    if self.remaining == Some(0) {
                        return Poll::Ready(Some(self.finish().map(|()| chunk.slice(..n))));
                    }
                    return Poll::Ready(Some(Ok(chunk.slice(..n))));
                }
                Poll::Ready(Some(Err(_))) => {
                    match self.start_resume(Error::transport("download response body failed")) {
                        Ok(()) => {
                            cx.waker().wake_by_ref();
                            return Poll::Pending;
                        }
                        Err(error) => {
                            self.finished = true;
                            self.verification = Verification::Unavailable;
                            return Poll::Ready(Some(Err(error)));
                        }
                    }
                }
                Poll::Ready(None) => {
                    if self.remaining != Some(0) {
                        match self
                            .start_resume(Error::stream_io("download ended before Content-Length"))
                        {
                            Ok(()) => {
                                cx.waker().wake_by_ref();
                                return Poll::Pending;
                            }
                            Err(error) => {
                                self.finished = true;
                                self.verification = Verification::Unavailable;
                                return Poll::Ready(Some(Err(error)));
                            }
                        }
                    }
                    return Poll::Ready(self.finish().err().map(Err));
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl DownloadReader {
    fn count_delivered(&self, bytes: usize) {
        if let Some(guard) = &self.progress {
            guard.reporter().add(bytes as u64);
        }
    }
    fn poll_terminal(
        &mut self,
        cx: &mut Context<'_>,
        terminal: Option<Result<Bytes, Error>>,
    ) -> Poll<Option<Result<Bytes, Error>>> {
        if self.progress_terminal.is_none() {
            if let Some(mut guard) = self.progress.take() {
                self.progress_terminal = Some(terminal);
                self.progress_finish = Some(Box::pin(async move {
                    guard.finish().await;
                }));
            } else {
                return Poll::Ready(terminal);
            }
        }
        match self
            .progress_finish
            .as_mut()
            .expect("progress finish exists")
            .as_mut()
            .poll(cx)
        {
            Poll::Pending => Poll::Pending,
            Poll::Ready(()) => {
                self.progress_finish = None;
                Poll::Ready(self.progress_terminal.take().expect("terminal exists"))
            }
        }
    }
}
impl Stream for DownloadReader {
    type Item = Result<Bytes, Error>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.progress_terminal.is_some() {
            return self.poll_terminal(cx, None);
        }
        match self.as_mut().poll_unmetered(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Some(Ok(bytes))) => {
                self.count_delivered(bytes.len());
                Poll::Ready(Some(Ok(bytes)))
            }
            Poll::Ready(terminal) => self.poll_terminal(cx, terminal),
        }
    }
}

impl tokio::io::AsyncRead for DownloadReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        loop {
            let result = if self.progress_terminal.is_some() {
                self.poll_terminal(cx, None)
            } else {
                match self.as_mut().poll_unmetered(cx) {
                    Poll::Ready(Some(Ok(bytes))) => Poll::Ready(Some(Ok(bytes))),
                    Poll::Ready(terminal) => self.poll_terminal(cx, terminal),
                    Poll::Pending => Poll::Pending,
                }
            };
            match result {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Ready(Some(Err(error))) => {
                    return Poll::Ready(Err(std::io::Error::other(error)));
                }
                Poll::Ready(Some(Ok(bytes))) if bytes.is_empty() => continue,
                Poll::Ready(Some(Ok(bytes))) => {
                    let count = bytes.len().min(buf.remaining());
                    buf.put_slice(&bytes[..count]);
                    self.read_buffer = bytes.slice(count..);
                    self.count_delivered(count);
                    return Poll::Ready(Ok(()));
                }
            }
        }
    }
}

impl FilesClient {
    /// Download the visible version of a file by bucket and name.
    ///
    /// Names are sent with their path segments intact, including `.` and `..`. Some external
    /// [URL parsers normalize dot segments](https://url.spec.whatwg.org/#path-state); use a
    /// raw-path-preserving client when sending native URLs separately.
    /// A 416 response to the first request yields an empty stream with verification unavailable
    /// only if the request sent a `Range` header. For a whole-object request, 416 is an error.
    pub async fn download_content(
        &self,
        bucket: &BucketName,
        name: &str,
        options: DownloadOptions,
    ) -> Result<DownloadReader, Error> {
        let path = crate::codec::encode_download_name(name).map(|encoded| {
            format!(
                "/file/{}/{encoded}",
                crate::codec::encode_info(bucket.as_str())
            )
        });
        self.download_from_path(path, options, None).await
    }

    /// Download one immutable file version by its validated file ID.
    ///
    /// For an SSE-C version, supply the same customer key used to encrypt it. The service does not
    /// retain that key. Inspect [`Error::kind`] and [`Error::status`] to classify failures.
    ///
    /// ```no_run
    /// # async fn example(client: &b2_sdk::Client, id: &b2_sdk::types::FileId, key: [u8; 32]) -> Result<(), b2_sdk::Error> {
    /// use b2_sdk::encryption::SseCustomerKey;
    /// use b2_sdk::files::download::DownloadOptions;
    /// let options = DownloadOptions::default().sse_customer_key(SseCustomerKey::new(key));
    /// let reader = client.files().download_by_id(id, options).await?;
    /// # let _ = reader;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn download_by_id(
        &self,
        file_id: &FileId,
        options: DownloadOptions,
    ) -> Result<DownloadReader, Error> {
        let encoded = crate::codec::encode_info(file_id.as_str()).replace("%20", "+");
        let path = Ok(format!("/b2api/v4/b2_download_file_by_id?fileId={encoded}"));
        self.download_from_path(path, options, Some(file_id.clone()))
            .await
    }

    /// Read download metadata by file ID without transferring its content.
    /// Pass the original customer key for an SSE-C file.
    pub async fn head_by_id(
        &self,
        file_id: &FileId,
        customer_key: Option<crate::encryption::SseCustomerKey>,
    ) -> Result<DownloadMetadata, Error> {
        let encoded = crate::codec::encode_info(file_id.as_str()).replace("%20", "+");
        let path = format!("/b2api/v4/b2_download_file_by_id?fileId={encoded}");
        self.head_from_path(&path, Some(file_id.clone()), customer_key)
            .await
    }

    /// Read download metadata by bucket and name without transferring its content.
    /// Pass the original customer key for an SSE-C file.
    pub async fn head_by_name(
        &self,
        bucket: &BucketName,
        name: &str,
        customer_key: Option<crate::encryption::SseCustomerKey>,
    ) -> Result<DownloadMetadata, Error> {
        let encoded = crate::codec::encode_download_name(name)?;
        let path = format!(
            "/file/{}/{encoded}",
            crate::codec::encode_info(bucket.as_str())
        );
        self.head_from_path(&path, None, customer_key).await
    }

    async fn head_from_path(
        &self,
        path: &str,
        expected_id: Option<FileId>,
        customer_key: Option<crate::encryption::SseCustomerKey>,
    ) -> Result<DownloadMetadata, Error> {
        let headers = customer_key.as_ref().map(|key| key.headers()).transpose()?;
        let (response, _) = self
            .client
            .download_with_method(http::Method::HEAD, path, None, 20, headers.as_ref())
            .await;
        let response = response?;
        if !response.status().is_success() {
            return Err(self
                .client
                .download_error(response, path, headers.as_ref())
                .await);
        }
        let id = if let Some(id) = expected_id {
            id
        } else {
            let value = response
                .headers()
                .get("x-bz-file-id")
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| Error::serialization("download metadata has no file ID"))?;
            FileId::new(value)
                .map_err(|_| Error::serialization("invalid download metadata file ID"))?
        };
        super::parallel::head_metadata(response.headers(), id)
    }

    async fn download_from_path(
        &self,
        path: Result<String, Error>,
        mut options: DownloadOptions,
        pinned_id: Option<FileId>,
    ) -> Result<DownloadReader, Error> {
        let mut guard =
            crate::progress::ProgressGuard::optional(options.progress_callback.take(), -1)?;
        match self
            .download_from_path_inner(path, options, pinned_id)
            .await
        {
            Ok(mut reader) => {
                if let Some(guard) = &guard {
                    guard
                        .reporter()
                        .set_total(i64::try_from(reader.metadata.content_length).unwrap_or(-1));
                }
                reader.progress = guard;
                Ok(reader)
            }
            Err(error) => {
                if let Some(guard) = &mut guard {
                    guard.finish().await;
                }
                Err(error)
            }
        }
    }

    async fn download_from_path_inner(
        &self,
        path: Result<String, Error>,
        options: DownloadOptions,
        pinned_id: Option<FileId>,
    ) -> Result<DownloadReader, Error> {
        if options.offset < 0 {
            return Err(Error::invalid_config(
                "download offset must not be negative",
            ));
        }
        if options.length == 0 {
            return Ok(DownloadReader {
                metadata: DownloadMetadata {
                    content_length: 0,
                    file_id: None,
                    content_type: None,
                    content_sha1: None,
                    file_info: Default::default(),
                },
                body: Box::pin(futures_util::stream::empty()),
                remaining: Some(0),
                expected_sha1: None,
                full_object: false,
                hasher: Sha1::new(),
                verification: Verification::Unavailable,
                finished: false,
                client: None,
                resume_id: None,
                sse_headers: None,
                start_offset: 0,
                object_total: None,
                transferred: 0,
                bounded: false,
                attempts: 0,
                allow_resume: false,
                resume: None,
                read_buffer: Bytes::new(),
                progress: None,
                progress_finish: None,
                progress_terminal: None,
            });
        }
        let range = if options.length < 0 {
            if options.offset == 0 {
                None
            } else {
                Some(format!("bytes={}-", options.offset))
            }
        } else {
            let end = options
                .offset
                .checked_add(options.length - 1)
                .ok_or_else(|| Error::invalid_config("download range overflows"))?;
            Some(format!("bytes={}-{end}", options.offset))
        };
        let path = path?;
        let sse_headers = options
            .sse_customer_key
            .as_ref()
            .map(|key| key.headers())
            .transpose()?;
        let (response, attempts) = self
            .client
            .download_with_retry(
                &path,
                range.as_deref(),
                options.attempt_budget,
                sse_headers.as_ref(),
            )
            .await;
        let response = response?;
        if range.is_some() && response.status() == http::StatusCode::RANGE_NOT_SATISFIABLE {
            let object_total = response
                .headers()
                .get(http::header::CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("bytes */"))
                .and_then(|value| value.parse::<u64>().ok());
            let file_id = response
                .headers()
                .get("x-bz-file-id")
                .and_then(|value| value.to_str().ok())
                .map(FileId::new)
                .transpose()
                .map_err(|_| Error::serialization("invalid file ID"))?;
            return Ok(DownloadReader {
                metadata: DownloadMetadata {
                    content_length: 0,
                    file_id,
                    content_type: None,
                    content_sha1: None,
                    file_info: Default::default(),
                },
                body: Box::pin(futures_util::stream::empty()),
                remaining: Some(0),
                expected_sha1: None,
                full_object: false,
                hasher: Sha1::new(),
                verification: Verification::Unavailable,
                finished: false,
                client: None,
                resume_id: None,
                sse_headers: None,
                start_offset: 0,
                object_total,
                transferred: 0,
                bounded: false,
                attempts: 0,
                allow_resume: false,
                resume: None,
                read_buffer: Bytes::new(),
                progress: None,
                progress_finish: None,
                progress_terminal: None,
            });
        }
        if !matches!(
            response.status(),
            http::StatusCode::OK | http::StatusCode::PARTIAL_CONTENT
        ) {
            return Err(self
                .client
                .download_error(response, &path, sse_headers.as_ref())
                .await);
        }
        if range.is_none() && response.status() == http::StatusCode::PARTIAL_CONTENT {
            return Err(range_error(0, "unsolicited partial response"));
        }
        let headers = response.headers();
        let length = if range.is_some() {
            validate_range_reply(
                response.status(),
                headers,
                options.offset as u64,
                (options.length > 0).then_some(options.length as u64),
            )?
        } else {
            headers
                .get(http::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(decimal)
                .ok_or_else(|| Error::stream_io("missing or invalid Content-Length"))?
        };
        let mut file_info = std::collections::BTreeMap::new();
        for (name, value) in headers {
            if let Some(encoded_name) = name.as_str().strip_prefix("x-bz-info-") {
                let key = crate::codec::decode_info(encoded_name)
                    .map_err(|_| Error::serialization("invalid file-info header name"))?;
                let raw = value
                    .to_str()
                    .map_err(|_| Error::serialization("invalid file-info header value"))?;
                let decoded = crate::codec::decode_info(raw)
                    .map_err(|_| Error::serialization("invalid file-info header value"))?;
                file_info.insert(key, decoded);
            }
        }
        let content_sha1 = headers
            .get("x-bz-content-sha1")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.strip_prefix("unverified:").unwrap_or(v))
            .filter(|v| v.len() == 40 && v.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(|v| v.to_ascii_lowercase());
        let checksum = headers
            .get("x-bz-content-sha1")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.strip_prefix("unverified:").unwrap_or(v));
        let checksum = if checksum == Some("none") {
            headers
                .get("x-bz-info-large_file_sha1")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| crate::codec::decode_info(v).ok())
        } else {
            checksum.map(str::to_owned)
        };
        let expected_sha1 = checksum
            .filter(|v| v.len() == 40 && v.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(|v| v.to_ascii_lowercase());
        let total = if response.status() == http::StatusCode::PARTIAL_CONTENT {
            headers
                .get(http::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.rsplit_once('/'))
                .and_then(|(_, n)| decimal(n))
        } else {
            Some(length)
        };
        let full_object = options.offset == 0 && total == Some(length);
        let file_id = headers
            .get("x-bz-file-id")
            .and_then(|v| v.to_str().ok())
            .map(FileId::new)
            .transpose()
            .map_err(|_| Error::serialization("invalid file ID"))?;
        let content_type = headers
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let resume_id = pinned_id.or_else(|| file_id.clone());
        let mut reader = DownloadReader {
            metadata: DownloadMetadata {
                content_length: length,
                file_id,
                content_type,
                content_sha1,
                file_info,
            },
            body: response.into_body(),
            remaining: Some(length),
            expected_sha1,
            full_object,
            hasher: Sha1::new(),
            verification: Verification::Pending,
            finished: false,
            client: Some(self.client.clone()),
            resume_id,
            sse_headers,
            start_offset: options.offset as u64,
            object_total: total,
            transferred: 0,
            bounded: options.length > 0,
            attempts,
            allow_resume: options.allow_resume,
            resume: None,
            read_buffer: Bytes::new(),
            progress: None,
            progress_finish: None,
            progress_terminal: None,
        };
        if length == 0 {
            reader.finish()?;
        }
        Ok(reader)
    }
}

#[cfg(test)]
mod tests {
    use super::{DownloadOptions, Verification};
    use crate::transport::{BoxFuture, HttpTransport, ResponseBody, TransportError};
    use crate::types::FileId;
    use crate::{Client, ClientOptions, ErrorKind};
    use bytes::Bytes;
    use futures_util::StreamExt;
    use http::{Method, Request, Response, StatusCode, header};
    use std::sync::Arc;

    #[derive(Debug)]
    struct RangeNotSatisfiable {
        expected_range: Option<&'static str>,
    }

    impl HttpTransport for RangeNotSatisfiable {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            assert!(request.uri().path().ends_with("/b2_authorize_account"));
            let body = Bytes::from_static(include_bytes!(
                "../../tests/fixtures/v4/authorize_account_master.json"
            ));
            Box::pin(async move { Ok(Response::new(body)) })
        }

        fn execute_stream(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            assert_eq!(request.method(), Method::GET);
            assert!(request.uri().path().ends_with("/b2_download_file_by_id"));
            assert_eq!(
                request
                    .headers()
                    .get(header::RANGE)
                    .map(|v| v.to_str().unwrap()),
                self.expected_range
            );
            let body: ResponseBody = Box::pin(futures_util::stream::empty());
            let response = Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, "bytes */3")
                .body(body)
                .unwrap();
            Box::pin(async move { Ok(response) })
        }
    }

    async fn download_client(expected_range: Option<&'static str>) -> Client {
        let transport = Arc::new(RangeNotSatisfiable { expected_range });
        Client::new(
            "test-key-id",
            "test-key",
            ClientOptions::new().transport(transport),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn whole_object_416_returns_http_error() {
        let result = download_client(None)
            .await
            .files()
            .download_by_id(&FileId::new("file-id").unwrap(), DownloadOptions::default())
            .await;
        let Err(error) = result else {
            panic!("whole-object download unexpectedly accepted HTTP 416");
        };
        assert_eq!(error.kind(), ErrorKind::Api);
        assert_eq!(error.status(), Some(416));
    }

    #[tokio::test]
    async fn ranged_416_returns_empty_stream() {
        let mut reader = download_client(Some("bytes=3-"))
            .await
            .files()
            .download_by_id(
                &FileId::new("file-id").unwrap(),
                DownloadOptions::default().range(3, -1),
            )
            .await
            .unwrap();
        assert_eq!(reader.metadata().content_length, 0);
        assert!(reader.next().await.is_none());
        assert_eq!(reader.verification(), Verification::Unavailable);
    }
}

#[cfg(test)]
#[path = "files_download_by_id_tests.rs"]
mod files_download_by_id_tests;

#[cfg(test)]
#[path = "files_download_content_tests.rs"]
mod files_download_content_tests;
