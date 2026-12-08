//! Bounded, ordered downloads pinned to a single file version.

fn chunk_count(total: u64, size: u64) -> u64 {
    total / size + u64::from(!total.is_multiple_of(size))
}

fn chunk_range(index: u64, total: u64, size: u64) -> Option<(u64, u64)> {
    let start = index.checked_mul(size)?;
    if start >= total {
        return None;
    }
    Some((start, start.saturating_add(size - 1).min(total - 1)))
}

use crate::client::Client;
use crate::encryption::SseCustomerKey;
use crate::error::Error;
use crate::files::FilesClient;
use crate::files::download::{DownloadMetadata, DownloadOptions, Verification};
use crate::types::{BucketName, FileId};
use bytes::{Bytes, BytesMut};
use futures_util::stream::FuturesUnordered;
use futures_util::{Stream, StreamExt};
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

/// A name to pin or an already-pinned version ID.
#[derive(Clone)]
#[non_exhaustive]
pub enum ParallelDownloadTarget {
    /// Resolve the currently visible version from its bucket and name.
    ///
    /// The initial name request preserves path segments, as in [`FilesClient::download_content`].
    Name {
        /// Bucket name.
        bucket: BucketName,
        /// Object name.
        name: String,
    },
    /// Read exactly this version.
    Id(FileId),
}

impl std::fmt::Debug for ParallelDownloadTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Name { .. } => f.write_str("Name([REDACTED])"),
            Self::Id(_) => f.write_str("Id([REDACTED])"),
        }
    }
}

/// Configuration for bounded parallel downloads.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ParallelDownloadOptions {
    chunk_size: u64,
    concurrency: usize,
    sse_customer_key: Option<SseCustomerKey>,
    progress_callback: Option<crate::progress::Callback>,
}
impl Default for ParallelDownloadOptions {
    fn default() -> Self {
        Self {
            chunk_size: 10_000_000,
            concurrency: 4,
            sse_customer_key: None,
            progress_callback: None,
        }
    }
}
impl ParallelDownloadOptions {
    /// Attach a per-transfer progress callback. Updates can coalesce; a terminal callback can
    /// accompany an error and does not imply success. Panics are caught when they unwind and disable future callbacks, including terminal delivery.
    /// The process panic hook may still run; forced cancellation delivers the terminal callback asynchronously.
    pub fn progress(mut self, callback: impl Fn(u64, i64) + Send + Sync + 'static) -> Self {
        self.progress_callback = Some(crate::progress::Callback::new(callback));
        self
    }
    /// Set the chunk size in bytes; zero is invalid.
    pub fn chunk_size(mut self, size: u64) -> Self {
        self.chunk_size = size;
        self
    }
    /// Set the maximum number of buffered or in-flight chunks (1 through 32).
    pub fn concurrency(mut self, value: usize) -> Self {
        self.concurrency = value;
        self
    }
    /// Supply the customer-managed key required to read an SSE-C object.
    pub fn sse_customer_key(mut self, key: SseCustomerKey) -> Self {
        self.sse_customer_key = Some(key);
        self
    }
}

type ChunkFuture =
    Pin<Box<dyn Future<Output = (u64, Result<(Bytes, Option<String>), Error>)> + Send>>;

/// An ordered, bounded stream of a single pinned file version.
pub struct ParallelDownload {
    client: Client,
    metadata: DownloadMetadata,
    id: Option<FileId>,
    size: u64,
    concurrency: usize,
    key: Option<SseCustomerKey>,
    next_to_schedule: u64,
    next_to_emit: u64,
    count: u64,
    ready: BTreeMap<u64, Bytes>,
    in_flight: FuturesUnordered<ChunkFuture>,
    hash: Sha1,
    expected_sha1: Option<String>,
    verification: Verification,
    finished: bool,
    progress: Option<crate::progress::ProgressGuard>,
    progress_finish: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    progress_terminal: Option<Option<Result<Bytes, Error>>>,
}
impl ParallelDownload {
    /// Metadata for the pinned version.
    pub fn metadata(&self) -> &DownloadMetadata {
        &self.metadata
    }
    /// Checksum status, resolved before the final chunk is returned.
    ///
    /// A mismatch returns an error in place of the final chunk. Earlier chunks may have
    /// been delivered, so discard the partial download on error. Empty files are checked
    /// during setup. Without a usable checksum the status resolves to `Unavailable`.
    pub fn verification(&self) -> Verification {
        self.verification
    }

    fn finish_verification(&mut self) -> Result<(), Error> {
        self.finished = true;
        self.verification = match &self.expected_sha1 {
            None => Verification::Unavailable,
            Some(expected) => {
                let actual: String = std::mem::take(&mut self.hash)
                    .finalize()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                if actual != *expected {
                    self.verification = Verification::Failed;
                    return Err(Error::checksum_mismatch("download SHA-1 mismatch"));
                }
                Verification::Verified
            }
        };
        Ok(())
    }

    fn schedule(&mut self) {
        while self.next_to_schedule < self.count
            && self.in_flight.len() + self.ready.len() < self.concurrency
        {
            let index = self.next_to_schedule;
            self.next_to_schedule += 1;
            let (start, end) = chunk_range(index, self.metadata.content_length, self.size)
                .expect("scheduled index is valid");
            let client = self.client.clone();
            let id = self.id.clone().expect("nonempty stream has a pinned ID");
            let key = self.key.clone();
            let total = self.metadata.content_length;
            self.in_flight.push(Box::pin(async move {
                let result = fetch_pinned_chunk(client, id, start, end, total, key, 0).await;
                (index, result)
            }));
        }
    }
}
impl ParallelDownload {
    fn poll_unmetered(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, Error>>> {
        loop {
            if self.finished {
                return Poll::Ready(None);
            }
            self.schedule();
            let next = self.next_to_emit;
            if let Some(bytes) = self.ready.remove(&next) {
                self.next_to_emit += 1;
                self.hash.update(&bytes);
                if self.next_to_emit == self.count {
                    return Poll::Ready(Some(self.finish_verification().map(|()| bytes)));
                }
                return Poll::Ready(Some(Ok(bytes)));
            }
            match self.in_flight.poll_next_unpin(cx) {
                Poll::Ready(Some((index, Ok((bytes, checksum))))) => {
                    if self.expected_sha1.is_none() {
                        self.expected_sha1 = checksum;
                    }
                    self.ready.insert(index, bytes);
                }
                Poll::Ready(Some((_, Err(error)))) => {
                    self.finished = true;
                    self.verification = Verification::Unavailable;
                    self.in_flight = FuturesUnordered::new();
                    self.ready.clear();
                    return Poll::Ready(Some(Err(error)));
                }
                Poll::Ready(None) => {
                    self.finished = true;
                    self.verification = Verification::Unavailable;
                    return Poll::Ready(Some(Err(Error::stream_io(
                        "parallel download ended early",
                    ))));
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl ParallelDownload {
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
impl Stream for ParallelDownload {
    type Item = Result<Bytes, Error>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.progress_terminal.is_some() {
            return self.poll_terminal(cx, None);
        }
        match self.as_mut().poll_unmetered(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Some(Ok(bytes))) => {
                if let Some(guard) = &self.progress {
                    guard.reporter().add(bytes.len() as u64);
                }
                Poll::Ready(Some(Ok(bytes)))
            }
            Poll::Ready(terminal) => self.poll_terminal(cx, terminal),
        }
    }
}

async fn collect_chunk(
    reader: &mut crate::files::download::DownloadReader,
) -> Result<Bytes, Error> {
    let mut bytes = BytesMut::new();
    while let Some(chunk) = reader.next().await {
        bytes.extend_from_slice(&chunk?);
    }
    Ok(bytes.freeze())
}

async fn fetch_pinned_chunk(
    client: Client,
    id: FileId,
    start: u64,
    end: u64,
    total: u64,
    key: Option<SseCustomerKey>,
    mut attempts: u32,
) -> Result<(Bytes, Option<String>), Error> {
    loop {
        if attempts >= 20 {
            return Err(Error::stream_io("parallel download retry budget exhausted"));
        }
        if attempts > 0 {
            client.download_retry_delay(attempts).await;
        }
        let mut options = DownloadOptions::default()
            .range(start as i64, (end - start + 1) as i64)
            .without_resume()
            .attempt_budget(20 - attempts);
        if let Some(key) = key.clone() {
            options = options.sse_customer_key(key);
        }
        let mut reader = client.files().download_by_id(&id, options).await?;
        attempts += reader.attempts();
        if reader.object_total() != Some(total) {
            return Err(crate::files::download::range_error(
                start,
                "object total changed during parallel download",
            ));
        }
        let expected = checksum(reader.metadata());
        reader.defer_verification();
        match collect_chunk(&mut reader).await {
            Ok(bytes) if bytes.len() as u64 == end - start + 1 => return Ok((bytes, expected)),
            Ok(_) => {
                return Err(crate::files::download::range_error(
                    start,
                    "chunk length mismatch",
                ));
            }
            Err(error)
                if matches!(
                    error.kind(),
                    crate::ErrorKind::Transport
                        | crate::ErrorKind::Timeout
                        | crate::ErrorKind::StreamIo
                ) && attempts < 20 =>
            {
                continue;
            }
            Err(error) => return Err(error),
        }
    }
}

fn checksum(metadata: &DownloadMetadata) -> Option<String> {
    let value = metadata.content_sha1.as_ref().or_else(|| {
        metadata
            .file_info
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("large_file_sha1"))
            .map(|(_, v)| v)
    });
    value
        .filter(|v| v.len() == 40 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(|v| v.to_ascii_lowercase())
}

pub(crate) fn head_metadata(
    headers: &http::HeaderMap,
    id: FileId,
) -> Result<DownloadMetadata, Error> {
    let length = headers
        .get(http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|v| v.parse::<u64>().ok())
        .ok_or_else(|| Error::stream_io("missing or invalid Content-Length"))?;
    let content_type = headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let content_sha1 = headers
        .get("x-bz-content-sha1")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.strip_prefix("unverified:").unwrap_or(v))
        .filter(|v| v.len() == 40 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned);
    let mut file_info = BTreeMap::new();
    for (name, value) in headers {
        if let Some(key) = name.as_str().strip_prefix("x-bz-info-") {
            let key = crate::codec::decode_info(key)
                .map_err(|_| Error::serialization("invalid file-info header name"))?;
            let value = value
                .to_str()
                .ok()
                .and_then(|v| crate::codec::decode_info(v).ok())
                .ok_or_else(|| Error::serialization("invalid file-info header value"))?;
            file_info.insert(key, value);
        }
    }
    Ok(DownloadMetadata {
        content_length: length,
        file_id: Some(id),
        content_type,
        content_sha1,
        file_info,
    })
}

impl FilesClient {
    /// Download one version concurrently in bounded, ordered chunks.
    /// Dropping the stream drops all in-flight request futures; callers may apply their own deadline.
    pub async fn parallel_download(
        &self,
        target: ParallelDownloadTarget,
        mut options: ParallelDownloadOptions,
    ) -> Result<ParallelDownload, Error> {
        let mut guard =
            crate::progress::ProgressGuard::optional(options.progress_callback.take(), -1)?;
        match self.parallel_download_inner(target, options).await {
            Ok(mut stream) => {
                if let Some(guard) = &guard {
                    guard
                        .reporter()
                        .set_total(i64::try_from(stream.metadata.content_length).unwrap_or(-1));
                }
                stream.progress = guard;
                Ok(stream)
            }
            Err(error) => {
                if let Some(guard) = &mut guard {
                    guard.finish().await;
                }
                Err(error)
            }
        }
    }

    async fn parallel_download_inner(
        &self,
        target: ParallelDownloadTarget,
        options: ParallelDownloadOptions,
    ) -> Result<ParallelDownload, Error> {
        if options.chunk_size == 0
            || options.chunk_size > i64::MAX as u64
            || !(1..=32).contains(&options.concurrency)
        {
            return Err(Error::invalid_config(
                "invalid parallel download chunk size or concurrency",
            ));
        }
        let mut ready = BTreeMap::new();
        let mut first_checksum = None;
        let (id, metadata, first_scheduled) = match target {
            ParallelDownloadTarget::Name { bucket, name } => {
                let mut opts = DownloadOptions::default()
                    .range(0, options.chunk_size as i64)
                    .without_resume();
                if let Some(key) = options.sse_customer_key.clone() {
                    opts = opts.sse_customer_key(key);
                }
                let mut reader = self.download_content(&bucket, &name, opts).await?;
                let mut metadata = reader.metadata().clone();
                // A ranged GET reports the object size through Content-Range: a 206, or a
                // 416 carrying `bytes */total`. A 416 without any total is only legitimate
                // for an empty object, since an offset-0 range is unsatisfiable only at
                // length 0. Confirm that with a HEAD rather than inferring emptiness from
                // the bare 416: a non-empty or hostile response must never be delivered as
                // an empty success. When the object is empty, attribute the result to what
                // the HEAD actually resolved, so the returned metadata cannot describe a
                // different (concurrently replaced) version than the one reported empty.
                let total = match reader.object_total() {
                    Some(total) => total,
                    None => {
                        let head = self
                            .head_by_name(&bucket, &name, options.sse_customer_key.clone())
                            .await?;
                        if head.content_length != 0 {
                            return Err(crate::files::download::range_error(
                                0,
                                "416 response without a total for a non-empty object",
                            ));
                        }
                        metadata = head;
                        0
                    }
                };
                if total > 0 && reader.metadata().content_length == 0 {
                    return Err(crate::files::download::range_error(
                        0,
                        "416 for nonempty object",
                    ));
                }
                let id = metadata.file_id.clone();
                if total > 0 && id.is_none() {
                    return Err(Error::stream_io("download response has no file ID to pin"));
                }
                let attempts = reader.attempts();
                reader.defer_verification();
                let (first, retry_checksum) = match collect_chunk(&mut reader).await {
                    Ok(bytes) => (bytes, None),
                    Err(error)
                        if total > 0
                            && attempts < 20
                            && matches!(
                                error.kind(),
                                crate::ErrorKind::Transport
                                    | crate::ErrorKind::Timeout
                                    | crate::ErrorKind::StreamIo
                            ) =>
                    {
                        let id = id.clone().expect("nonempty response has a pinned ID");
                        let (_, end) =
                            chunk_range(0, total, options.chunk_size).expect("nonempty file");
                        fetch_pinned_chunk(
                            self.client.clone(),
                            id,
                            0,
                            end,
                            total,
                            options.sse_customer_key.clone(),
                            attempts,
                        )
                        .await?
                    }
                    Err(error) => return Err(error),
                };
                if first.len() as u64 != total.min(options.chunk_size) {
                    return Err(crate::files::download::range_error(
                        0,
                        "chunk length mismatch",
                    ));
                }
                first_checksum = retry_checksum;
                metadata.content_length = total;
                if total > 0 {
                    ready.insert(0, first);
                }
                (id, metadata, u64::from(total > 0))
            }
            ParallelDownloadTarget::Id(id) => {
                let path = format!(
                    "/b2api/v4/b2_download_file_by_id?fileId={}",
                    crate::codec::encode_info(id.as_str()).replace("%20", "+")
                );
                let headers = options
                    .sse_customer_key
                    .as_ref()
                    .map(|key| key.headers())
                    .transpose()?;
                let (response, _) = self
                    .client
                    .download_with_method(http::Method::HEAD, &path, None, 20, headers.as_ref())
                    .await;
                let response = response?;
                if !response.status().is_success() {
                    return Err(self
                        .client
                        .download_error(response, &path, headers.as_ref())
                        .await);
                }
                let metadata = head_metadata(response.headers(), id.clone())?;
                (Some(id), metadata, 0)
            }
        };
        if metadata.content_length > i64::MAX as u64 {
            return Err(Error::stream_io("file length exceeds supported range"));
        }
        let count = chunk_count(metadata.content_length, options.chunk_size);
        let expected_sha1 = checksum(&metadata).or(first_checksum);
        let mut stream = ParallelDownload {
            client: self.client.clone(),
            metadata,
            id,
            size: options.chunk_size,
            concurrency: options.concurrency,
            key: options.sse_customer_key,
            next_to_schedule: first_scheduled,
            next_to_emit: 0,
            count,
            ready,
            in_flight: FuturesUnordered::new(),
            hash: Sha1::new(),
            expected_sha1,
            verification: Verification::Pending,
            finished: false,
            progress: None,
            progress_finish: None,
            progress_terminal: None,
        };
        if count == 0 {
            stream.finish_verification()?;
        }
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::{chunk_count, chunk_range};
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn chunk_ranges_cover_length_exactly(total in 0u64..5000, size in 1u64..300) {
            let count = chunk_count(total, size);
            let mut next = 0;
            for index in 0..count {
                let (start, end) = chunk_range(index, total, size).unwrap();
                prop_assert_eq!(start, next);
                prop_assert!(end >= start);
                prop_assert!(end - start < size);
                next = end + 1;
            }
            prop_assert_eq!(next, total);
            prop_assert_eq!(chunk_range(count, total, size), None);
        }
    }

    #[test]
    fn chunk_planner_handles_integer_boundaries() {
        let total = u64::MAX;
        let size = u64::MAX - 1;
        assert_eq!(chunk_count(total, size), 2);
        assert_eq!(chunk_range(0, total, size), Some((0, u64::MAX - 2)));
        assert_eq!(
            chunk_range(1, total, size),
            Some((u64::MAX - 1, u64::MAX - 1))
        );
        assert_eq!(chunk_range(2, total, size), None);
    }
}

#[cfg(test)]
#[path = "large_parallel_download_tests.rs"]
mod large_parallel_download_tests;
