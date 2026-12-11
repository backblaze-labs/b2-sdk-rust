//! Public-client contracts for bounded parallel downloads.
use crate::files::download::Verification;
use crate::files::parallel::{ParallelDownloadOptions, ParallelDownloadTarget};
use crate::transport::{BoxFuture, HttpTransport, ResponseBody, TransportError};
use crate::types::{BucketName, FileId};
use crate::{Client, ClientOptions};
use bytes::Bytes;
use futures_util::StreamExt;
use http::{Method, Request, Response};
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
struct Mock {
    calls: Mutex<Vec<(Method, String, Option<String>)>>,
    checksum: Mutex<Option<&'static str>>,
    missing_id: Mutex<bool>,
    bad_range: Mutex<bool>,
    sse: Mutex<Vec<bool>>,
    empty: Mutex<bool>,
    info_sha1: Mutex<Option<&'static str>>,
    head_no_checksum: Mutex<bool>,
    short_once: Mutex<bool>,
    failing_requests: Mutex<usize>,
    short_initial_range: Mutex<bool>,
    empty_200: Mutex<bool>,
    contradictory_416: Mutex<bool>,
    middle_416: Mutex<bool>,
    missing_total_416: Mutex<bool>,
}
impl HttpTransport for Mock {
    fn execute(&self, _: Request<Bytes>) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async {
            Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                "../../tests/fixtures/v4/authorize_account_master.json"
            ))))
        })
    }
    fn execute_stream(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
        let method = request.method().clone();
        let headers = request.headers();
        let key = headers.get("x-bz-server-side-encryption-customer-key");
        let md5 = headers.get("x-bz-server-side-encryption-customer-key-md5");
        self.sse.lock().unwrap().push(
            headers
                .get("x-bz-server-side-encryption-customer-algorithm")
                .is_some_and(|v| v == "AES256")
                && key.is_some_and(|v| v.is_sensitive())
                && md5.is_some_and(|v| v.is_sensitive()),
        );
        let path = request.uri().path_and_query().unwrap().as_str().to_owned();
        let by_name = path.starts_with("/file/");
        let range = request
            .headers()
            .get("range")
            .map(|v| v.to_str().unwrap().to_owned());
        self.calls
            .lock()
            .unwrap()
            .push((method.clone(), path, range.clone()));
        if self.calls.lock().unwrap().len() <= *self.failing_requests.lock().unwrap() {
            let body: ResponseBody = Box::pin(futures_util::stream::iter(vec![Ok(
                Bytes::from_static(br#"{"code":"service_unavailable","message":"try again"}"#),
            )]));
            return Box::pin(
                async move { Ok(Response::builder().status(503).body(body).unwrap()) },
            );
        }
        let data = b"abcde";
        let mut builder = Response::builder()
            .header("x-bz-file-id", "pinned-id")
            .header(
                "x-bz-content-sha1",
                self.checksum
                    .lock()
                    .unwrap()
                    .unwrap_or("03de6c570bfe24bfc328ccd7ca46b76eadaf4334"),
            )
            .header("content-type", "text/plain");
        if *self.head_no_checksum.lock().unwrap() && method == Method::HEAD {
            builder = Response::builder()
                .header("x-bz-file-id", "pinned-id")
                .header("content-type", "text/plain");
        }
        if *self.missing_id.lock().unwrap() {
            builder = Response::builder().header("content-type", "text/plain");
        }
        if let Some(value) = *self.info_sha1.lock().unwrap() {
            builder = builder.header("x-bz-info-large_file_sha1", value);
        }
        let is_empty = *self.empty.lock().unwrap();
        let bytes = if *self.middle_416.lock().unwrap() && range.as_deref() == Some("bytes=2-3") {
            builder = builder.status(416).header("content-range", "bytes */5");
            Bytes::new()
        } else if *self.missing_total_416.lock().unwrap() && method != Method::HEAD {
            builder = builder.status(416);
            Bytes::new()
        } else if *self.contradictory_416.lock().unwrap() {
            builder = builder.status(416).header("content-range", "bytes */5");
            Bytes::new()
        } else if is_empty {
            builder = if method == Method::HEAD {
                builder.status(200).header("content-length", "0")
            } else {
                if *self.empty_200.lock().unwrap() {
                    builder.status(200).header("content-length", "0")
                } else {
                    builder.status(416).header("content-range", "bytes */0")
                }
            };
            Bytes::new()
        } else if method == Method::HEAD {
            builder = builder
                .status(200)
                .header("content-length", data.len().to_string());
            Bytes::new()
        } else {
            let (first, last) = range
                .as_deref()
                .unwrap()
                .strip_prefix("bytes=")
                .unwrap()
                .split_once('-')
                .unwrap();
            let start: usize = first.parse().unwrap();
            let end: usize = last.parse::<usize>().unwrap().min(data.len() - 1);
            builder = builder
                .status(206)
                .header("content-length", (end - start + 1).to_string())
                .header(
                    "content-range",
                    if *self.bad_range.lock().unwrap() && start > 0 {
                        format!("bytes {start}-{end}/999")
                    } else {
                        format!("bytes {start}-{end}/{}", data.len())
                    },
                );
            let mut short = self.short_once.lock().unwrap();
            if *short && start == 2 {
                *short = false;
                Bytes::copy_from_slice(&data[start..start + 1])
            } else if by_name && start == 0 && *self.short_initial_range.lock().unwrap() {
                Bytes::from_static(b"a")
            } else {
                Bytes::copy_from_slice(&data[start..=end])
            }
        };
        let stream: ResponseBody = Box::pin(futures_util::stream::iter(vec![Ok(bytes)]));
        Box::pin(async move { Ok(builder.body(stream).unwrap()) })
    }
}
async fn setup() -> (Client, Arc<Mock>) {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    (client, mock)
}

#[tokio::test]
async fn parallel_pins_file_id_and_never_requests_by_name() {
    let (client, mock) = setup().await;
    let target = ParallelDownloadTarget::Name {
        bucket: BucketName::new("bucket").unwrap(),
        name: "name".into(),
    };
    let options = ParallelDownloadOptions::default()
        .with_chunk_size(2)
        .with_concurrency(2);
    let mut reader = client
        .files()
        .parallel_download(target, options)
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(bytes, b"abcde");
    assert_eq!(reader.verification(), Verification::Verified);
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].1, "/file/bucket/name");
    assert!(
        calls
            .iter()
            .skip(1)
            .all(|c| c.1 == "/b2api/v4/b2_download_file_by_id?fileId=pinned-id")
    );
    assert_eq!(calls[0].2.as_deref(), Some("bytes=0-1"));
}

#[tokio::test]
async fn parallel_id_target_pins_with_head() {
    let (client, mock) = setup().await;
    let options = ParallelDownloadOptions::default()
        .with_chunk_size(2)
        .with_concurrency(2);
    let mut reader = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
            options,
        )
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(bytes, b"abcde");
    assert_eq!(reader.verification(), Verification::Verified);
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls[0].0, Method::HEAD);
    assert!(
        calls
            .iter()
            .all(|c| c.1 == "/b2api/v4/b2_download_file_by_id?fileId=pinned-id")
    );
    assert_eq!(calls.len(), 4);
}

#[tokio::test]
async fn by_id_head_rejects_mismatched_file_id() {
    let (client, mock) = setup().await;
    *mock.empty.lock().unwrap() = true;
    let error = client
        .files()
        .head_by_id(&FileId::new("requested-id").unwrap(), None)
        .await
        .expect_err("HEAD accepted zero-length metadata for a different version");
    assert_eq!(error.kind(), crate::ErrorKind::Serialization);
    assert!(!error.is_retryable());
    assert!(
        error
            .to_string()
            .contains("response file ID does not match request")
    );
    assert!(!format!("{error} {error:?}").contains("pinned-id"));
    assert_eq!(
        mock.calls.lock().unwrap().as_slice(),
        &[(
            Method::HEAD,
            "/b2api/v4/b2_download_file_by_id?fileId=requested-id".into(),
            None,
        )]
    );
}

#[tokio::test]
async fn parallel_by_id_head_rejects_mismatched_file_id() {
    let (client, mock) = setup().await;
    *mock.empty.lock().unwrap() = true;
    *mock.checksum.lock().unwrap() = Some("da39a3ee5e6b4b0d3255bfef95601890afd80709");
    let result = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Id(FileId::new("requested-id").unwrap()),
            ParallelDownloadOptions::default(),
        )
        .await;
    let Err(error) = result else {
        let reader = result.ok().unwrap();
        panic!(
            "parallel download accepted a different version: length={}, verification={:?}",
            reader.metadata().content_length,
            reader.verification(),
        );
    };
    assert_eq!(error.kind(), crate::ErrorKind::Serialization);
    assert!(!error.is_retryable());
    assert!(
        error
            .to_string()
            .contains("response file ID does not match request")
    );
    assert!(!format!("{error} {error:?}").contains("pinned-id"));
    assert_eq!(
        mock.calls.lock().unwrap().as_slice(),
        &[(
            Method::HEAD,
            "/b2api/v4/b2_download_file_by_id?fileId=requested-id".into(),
            None,
        )]
    );
}

#[tokio::test(start_paused = true)]
async fn chunk_zero_retry_uses_pinned_id() {
    #[derive(Debug, Default)]
    struct Interrupted(Mutex<Vec<(String, String)>>);
    impl HttpTransport for Interrupted {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../../tests/fixtures/v4/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            let path = req.uri().path_and_query().unwrap().as_str().to_owned();
            let range = req.headers()["range"].to_str().unwrap().to_owned();
            let mut calls = self.0.lock().unwrap();
            calls.push((path.clone(), range.clone()));
            let first = calls.len() == 1;
            let (start, end) = range
                .strip_prefix("bytes=")
                .unwrap()
                .split_once('-')
                .unwrap();
            let start: usize = start.parse().unwrap();
            let end = end.parse::<usize>().unwrap().min(4);
            let bytes = if first {
                Bytes::from_static(b"a")
            } else if path.starts_with("/file/") {
                Bytes::copy_from_slice(&b"vwxyz"[start..=end])
            } else {
                Bytes::copy_from_slice(&b"abcde"[start..=end])
            };
            let stream: ResponseBody = Box::pin(futures_util::stream::iter(vec![Ok(bytes)]));
            let response = Response::builder()
                .status(206)
                .header("content-length", (end - start + 1).to_string())
                .header("content-range", format!("bytes {start}-{end}/5"))
                .header("x-bz-file-id", "pinned-id")
                .body(stream)
                .unwrap();
            Box::pin(async move { Ok(response) })
        }
    }
    let mock = Arc::new(Interrupted::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let target = ParallelDownloadTarget::Name {
        bucket: BucketName::new("bucket").unwrap(),
        name: "name".into(),
    };
    let mut reader = client
        .files()
        .parallel_download(
            target,
            ParallelDownloadOptions::default().with_chunk_size(2),
        )
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(bytes, b"abcde");
    let calls = mock.0.lock().unwrap();
    assert_eq!(
        calls[1],
        (
            "/b2api/v4/b2_download_file_by_id?fileId=pinned-id".into(),
            "bytes=0-1".into()
        )
    );
}

#[tokio::test]
async fn parallel_sha1_mismatch_withholds_final_chunk() {
    let (client, mock) = setup().await;
    *mock.checksum.lock().unwrap() = Some("0000000000000000000000000000000000000000");
    let target = ParallelDownloadTarget::Name {
        bucket: BucketName::new("bucket").unwrap(),
        name: "name".into(),
    };
    let mut reader = client
        .files()
        .parallel_download(
            target,
            ParallelDownloadOptions::default().with_chunk_size(3),
        )
        .await
        .unwrap();
    assert_eq!(reader.metadata().content_length, 5);
    assert_eq!(reader.next().await.unwrap().unwrap(), b"abc"[..]);
    assert_eq!(reader.verification(), Verification::Pending);
    assert_eq!(
        reader.next().await.unwrap().unwrap_err().kind(),
        crate::ErrorKind::ChecksumMismatch
    );
    assert_eq!(reader.verification(), Verification::Failed);
    assert!(reader.next().await.is_none());
}

#[tokio::test]
async fn parallel_sha1_resolves_at_advertised_length() {
    for (checksum, expected) in [
        (None, Verification::Verified),
        (Some("none"), Verification::Unavailable),
    ] {
        let (client, mock) = setup().await;
        *mock.checksum.lock().unwrap() = checksum;
        let mut reader = client
            .files()
            .parallel_download(
                ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
                ParallelDownloadOptions::default().with_chunk_size(2),
            )
            .await
            .unwrap();
        let mut data = Vec::new();
        while (data.len() as u64) < reader.metadata().content_length {
            data.extend_from_slice(&reader.next().await.unwrap().unwrap());
        }
        assert_eq!(data, b"abcde");
        assert_eq!(reader.verification(), expected);
    }
}

#[tokio::test]
async fn pin_without_file_id_fails() {
    let (client, mock) = setup().await;
    *mock.missing_id.lock().unwrap() = true;
    let target = ParallelDownloadTarget::Name {
        bucket: BucketName::new("bucket").unwrap(),
        name: "name".into(),
    };
    let err = match client
        .files()
        .parallel_download(
            target,
            ParallelDownloadOptions::default().with_chunk_size(2),
        )
        .await
    {
        Err(err) => err,
        Ok(_) => panic!("missing pin accepted"),
    };
    assert_eq!(err.kind(), crate::ErrorKind::StreamIo);
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn concurrency_and_chunk_size_out_of_range_rejected() {
    let (client, mock) = setup().await;
    for options in [
        ParallelDownloadOptions::default().with_concurrency(0),
        ParallelDownloadOptions::default().with_concurrency(33),
        ParallelDownloadOptions::default().with_chunk_size(0),
        ParallelDownloadOptions::default().with_chunk_size(i64::MAX as u64 + 1),
    ] {
        let err = match client
            .files()
            .parallel_download(
                ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
                options,
            )
            .await
        {
            Err(err) => err,
            Ok(_) => panic!("invalid options accepted"),
        };
        assert_eq!(err.kind(), crate::ErrorKind::InvalidConfig);
    }
    assert!(mock.calls.lock().unwrap().is_empty());
    let files = client.files();
    let largest_chunk_size = files
        .parallel_download(
            ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
            ParallelDownloadOptions::default().with_chunk_size(i64::MAX as u64),
        )
        .await
        .expect("largest supported chunk size must be accepted");
    assert_eq!(largest_chunk_size.metadata().content_length, 5);
    for limit in [1, 32] {
        let mut reader = client
            .files()
            .parallel_download(
                ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
                ParallelDownloadOptions::default()
                    .with_chunk_size(2)
                    .with_concurrency(limit),
            )
            .await
            .expect("boundary concurrency must be accepted");
        while let Some(chunk) = reader.next().await {
            chunk.unwrap();
        }
    }
}

#[tokio::test]
async fn bad_chunk_range_fails_whole_download_without_retry() {
    let (client, mock) = setup().await;
    *mock.bad_range.lock().unwrap() = true;
    let mut reader = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
            ParallelDownloadOptions::default()
                .with_chunk_size(2)
                .with_concurrency(1),
        )
        .await
        .unwrap();
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"ab")
    );
    let error = reader.next().await.unwrap().unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::StreamIo);
    assert!(
        std::error::Error::source(&error)
            .unwrap()
            .is::<crate::files::download::InvalidRangeResponse>()
    );
    assert!(reader.next().await.is_none());
    assert_eq!(mock.calls.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn parallel_sha1_unavailable_without_checksum() {
    let (client, mock) = setup().await;
    *mock.checksum.lock().unwrap() = Some("none");
    let mut reader = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
            ParallelDownloadOptions::default().with_chunk_size(2),
        )
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(bytes, b"abcde");
    assert_eq!(reader.verification(), Verification::Unavailable);
}

#[derive(Debug)]
struct Gated {
    started: Mutex<Vec<usize>>,
    active: std::sync::atomic::AtomicUsize,
    peak: std::sync::atomic::AtomicUsize,
    gates: [tokio::sync::Semaphore; 5],
    fatal_index: Mutex<Option<usize>>,
}
impl Default for Gated {
    fn default() -> Self {
        Self {
            started: Mutex::new(Vec::new()),
            active: std::sync::atomic::AtomicUsize::new(0),
            peak: std::sync::atomic::AtomicUsize::new(0),
            gates: std::array::from_fn(|_| tokio::sync::Semaphore::new(0)),
            fatal_index: Mutex::new(None),
        }
    }
}
struct Active<'a>(&'a std::sync::atomic::AtomicUsize);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}
impl HttpTransport for Gated {
    fn execute(&self, _: Request<Bytes>) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async {
            Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                "../../tests/fixtures/v4/authorize_account_master.json"
            ))))
        })
    }
    fn execute_stream(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
        let method = request.method().clone();
        let index = request.headers().get("range").map(|r| {
            r.to_str()
                .unwrap()
                .strip_prefix("bytes=")
                .unwrap()
                .split_once('-')
                .unwrap()
                .0
                .parse::<usize>()
                .unwrap()
        });
        Box::pin(async move {
            if method == Method::HEAD {
                let body: ResponseBody = Box::pin(futures_util::stream::empty());
                return Ok(Response::builder()
                    .status(200)
                    .header("content-length", "5")
                    .header(
                        "x-bz-content-sha1",
                        "03de6c570bfe24bfc328ccd7ca46b76eadaf4334",
                    )
                    .body(body)
                    .unwrap());
            }
            let index = index.unwrap();
            self.started.lock().unwrap().push(index);
            let active = self
                .active
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1;
            self.peak
                .fetch_max(active, std::sync::atomic::Ordering::SeqCst);
            let _guard = Active(&self.active);
            self.gates[index].acquire().await.unwrap().forget();
            if *self.fatal_index.lock().unwrap() == Some(index) {
                let body: ResponseBody = Box::pin(futures_util::stream::empty());
                return Ok(Response::builder().status(404).body(body).unwrap());
            }
            let body: ResponseBody = Box::pin(futures_util::stream::iter(vec![Ok(
                Bytes::copy_from_slice(&b"abcde"[index..=index]),
            )]));
            Ok(Response::builder()
                .status(206)
                .header("content-length", "1")
                .header("content-range", format!("bytes {index}-{index}/5"))
                .header("x-bz-file-id", "pinned-id")
                .body(body)
                .unwrap())
        })
    }
}
async fn gated_reader() -> (crate::files::parallel::ParallelDownload, Arc<Gated>) {
    let mock = Arc::new(Gated::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let reader = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
            ParallelDownloadOptions::default()
                .with_chunk_size(1)
                .with_concurrency(3),
        )
        .await
        .unwrap();
    (reader, mock)
}
#[tokio::test]
async fn concurrency_bound_and_reorder_buffer_respected() {
    use std::task::Poll;
    let (mut reader, mock) = gated_reader().await;
    let mut next = Box::pin(reader.next());
    assert!(matches!(futures_util::poll!(&mut next), Poll::Pending));
    assert_eq!(*mock.started.lock().unwrap(), vec![0, 1, 2]);
    mock.gates[2].add_permits(1);
    assert!(matches!(futures_util::poll!(&mut next), Poll::Pending));
    mock.gates[1].add_permits(1);
    assert!(matches!(futures_util::poll!(&mut next), Poll::Pending));
    assert_eq!(
        *mock.started.lock().unwrap(),
        vec![0, 1, 2],
        "buffered chunks must hold the concurrency slots"
    );
    mock.gates[0].add_permits(1);
    assert_eq!(next.await.unwrap().unwrap(), Bytes::from_static(b"a"));
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"b")
    );
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"c")
    );
    mock.gates[3].add_permits(1);
    mock.gates[4].add_permits(1);
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"d")
    );
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"e")
    );
    assert!(reader.next().await.is_none());
    assert_eq!(reader.verification(), Verification::Verified);
    assert_eq!(mock.peak.load(std::sync::atomic::Ordering::SeqCst), 3);
}
#[tokio::test]
async fn drop_cancels_all_chunks_synchronously() {
    use std::task::Poll;
    let (mut reader, mock) = gated_reader().await;
    let mut next = Box::pin(reader.next());
    assert!(matches!(futures_util::poll!(&mut next), Poll::Pending));
    drop(next);
    assert_eq!(mock.active.load(std::sync::atomic::Ordering::SeqCst), 3);
    drop(reader);
    assert_eq!(mock.active.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn parallel_sends_sse_c_on_all_requests() {
    let (client, mock) = setup().await;
    for target in [
        ParallelDownloadTarget::Name {
            bucket: BucketName::new("bucket").unwrap(),
            name: "name".into(),
        },
        ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
    ] {
        let options = ParallelDownloadOptions::default()
            .with_chunk_size(2)
            .with_sse_customer_key(crate::encryption::SseCustomerKey::new([42; 32]));
        let mut reader = client
            .files()
            .parallel_download(target, options)
            .await
            .unwrap();
        while let Some(chunk) = reader.next().await {
            chunk.unwrap();
        }
    }
    let values = mock.sse.lock().unwrap();
    assert_eq!(values.len(), 7);
    assert!(values.iter().all(|present| *present));
}

#[tokio::test]
async fn nonempty_object_with_416_is_an_error() {
    let (client, mock) = setup().await;
    *mock.contradictory_416.lock().unwrap() = true;
    let result = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Name {
                bucket: BucketName::new("bucket").unwrap(),
                name: "name".into(),
            },
            ParallelDownloadOptions::default(),
        )
        .await;
    let error = result.err().expect("416 for a nonempty object must fail");
    assert_eq!(error.kind(), crate::ErrorKind::StreamIo);
    assert!(!error.is_retryable());
    let source = std::error::Error::source(&error)
        .and_then(|cause| cause.downcast_ref::<crate::files::download::InvalidRangeResponse>())
        .expect("a satisfiable range rejected with 416 must have an InvalidRangeResponse cause");
    assert_eq!(
        source.to_string(),
        "GET range at offset 0: 416 for a satisfiable range"
    );
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn empty_object_no_chunk_requests() {
    let (client, mock) = setup().await;
    *mock.empty.lock().unwrap() = true;
    *mock.checksum.lock().unwrap() = Some("none");
    for target in [
        ParallelDownloadTarget::Name {
            bucket: BucketName::new("bucket").unwrap(),
            name: "name".into(),
        },
        ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
    ] {
        let mut reader = client
            .files()
            .parallel_download(target, ParallelDownloadOptions::default())
            .await
            .unwrap();
        assert!(reader.next().await.is_none());
        assert_eq!(reader.verification(), Verification::Unavailable);
    }
    assert_eq!(mock.calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn parallel_uses_large_file_sha1_fallback() {
    let (client, mock) = setup().await;
    *mock.checksum.lock().unwrap() = Some("none");
    *mock.info_sha1.lock().unwrap() = Some("03DE6C570BFE24BFC328CCD7CA46B76EADAF4334");
    let mut reader = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
            ParallelDownloadOptions::default().with_chunk_size(2),
        )
        .await
        .unwrap();
    while let Some(chunk) = reader.next().await {
        chunk.unwrap();
    }
    assert_eq!(reader.verification(), Verification::Verified);
}

#[tokio::test]
async fn parallel_checksum_can_come_from_chunk_when_head_has_none() {
    let (client, mock) = setup().await;
    *mock.head_no_checksum.lock().unwrap() = true;
    let mut reader = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
            ParallelDownloadOptions::default().with_chunk_size(2),
        )
        .await
        .unwrap();
    while let Some(chunk) = reader.next().await {
        chunk.unwrap();
    }
    assert_eq!(reader.verification(), Verification::Verified);
}

#[tokio::test(start_paused = true)]
async fn chunk_retry_is_independent_and_resets_buffer() {
    let (client, mock) = setup().await;
    *mock.short_once.lock().unwrap() = true;
    let mut reader = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
            ParallelDownloadOptions::default()
                .with_chunk_size(2)
                .with_concurrency(1),
        )
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(bytes, b"abcde");
    let calls = mock.calls.lock().unwrap();
    let ranges: Vec<_> = calls.iter().filter_map(|c| c.2.as_deref()).collect();
    assert_eq!(
        ranges,
        vec!["bytes=0-1", "bytes=2-3", "bytes=2-3", "bytes=4-4"]
    );
}
#[tokio::test(start_paused = true)]
async fn short_parallel_chunk_without_checksum_is_rejected() {
    let (client, mock) = setup().await;
    *mock.checksum.lock().unwrap() = Some("none");
    *mock.short_once.lock().unwrap() = true;
    let error =
        super::fetch_pinned_chunk(client, FileId::new("pinned-id").unwrap(), 2, 3, 5, None, 19)
            .await
            .unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::StreamIo);
    assert!(
        error
            .to_string()
            .contains("download ended before Content-Length")
    );
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
    assert!(!super::chunk_has_expected_length(1, 2));
}

#[tokio::test]
async fn fatal_chunk_error_cancels_siblings() {
    use std::task::Poll;
    let (mut reader, mock) = gated_reader().await;
    *mock.fatal_index.lock().unwrap() = Some(1);
    let mut next = Box::pin(reader.next());
    assert!(matches!(futures_util::poll!(&mut next), Poll::Pending));
    assert_eq!(mock.active.load(std::sync::atomic::Ordering::SeqCst), 3);
    mock.gates[1].add_permits(1);
    let err = next.await.unwrap().unwrap_err();
    assert_eq!(err.kind(), crate::ErrorKind::Api);
    assert_eq!(mock.active.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(reader.next().await.is_none());
}
#[tokio::test]
async fn default_chunk_size_is_ten_million() {
    let (client, mock) = setup().await;
    let target = ParallelDownloadTarget::Name {
        bucket: BucketName::new("bucket").unwrap(),
        name: "name".into(),
    };
    let mut reader = client
        .files()
        .parallel_download(target, ParallelDownloadOptions::default())
        .await
        .unwrap();
    while let Some(chunk) = reader.next().await {
        chunk.unwrap();
    }
    assert_eq!(
        mock.calls.lock().unwrap()[0].2.as_deref(),
        Some("bytes=0-9999999")
    );
}

#[tokio::test(start_paused = true)]
async fn pre_pin_failure_retries_by_name_then_pins_by_id() {
    let (client, mock) = setup().await;
    *mock.failing_requests.lock().unwrap() = 1;
    let target = ParallelDownloadTarget::Name {
        bucket: BucketName::new("bucket").unwrap(),
        name: "name".into(),
    };
    let mut reader = client
        .files()
        .parallel_download(
            target,
            ParallelDownloadOptions::default().with_chunk_size(2),
        )
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(bytes, b"abcde");
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls[0].1, "/file/bucket/name");
    assert_eq!(calls[1].1, "/file/bucket/name");
    assert!(
        calls
            .iter()
            .skip(2)
            .all(|call| call.1 == "/b2api/v4/b2_download_file_by_id?fileId=pinned-id")
    );
}
#[tokio::test]
async fn empty_name_200_yields_empty_stream() {
    let (client, mock) = setup().await;
    *mock.empty.lock().unwrap() = true;
    *mock.checksum.lock().unwrap() = Some("none");
    *mock.empty_200.lock().unwrap() = true;
    let target = ParallelDownloadTarget::Name {
        bucket: BucketName::new("bucket").unwrap(),
        name: "name".into(),
    };
    let mut reader = client
        .files()
        .parallel_download(target, ParallelDownloadOptions::default())
        .await
        .unwrap();
    assert!(reader.next().await.is_none());
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}

#[test]
fn parallel_target_debug_redacts_file_identity() {
    let id = ParallelDownloadTarget::Id(FileId::new("private-file-id-canary").unwrap());
    let name = ParallelDownloadTarget::Name {
        bucket: BucketName::new("bucket").unwrap(),
        name: "private-name-canary".into(),
    };
    assert_eq!(format!("{id:?}"), "Id([REDACTED])");
    assert_eq!(format!("{name:?}"), "Name([REDACTED])");
}

#[tokio::test]
async fn empty_name_response_without_file_id_succeeds() {
    let (client, mock) = setup().await;
    *mock.empty.lock().unwrap() = true;
    *mock.empty_200.lock().unwrap() = true;
    *mock.missing_id.lock().unwrap() = true;
    let target = ParallelDownloadTarget::Name {
        bucket: BucketName::new("bucket").unwrap(),
        name: "name".into(),
    };
    let mut reader = client
        .files()
        .parallel_download(target, ParallelDownloadOptions::default())
        .await
        .unwrap();
    assert!(reader.next().await.is_none());
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn empty_object_verifies_available_checksum() {
    let (client, mock) = setup().await;
    *mock.empty.lock().unwrap() = true;
    *mock.empty_200.lock().unwrap() = true;
    *mock.checksum.lock().unwrap() = Some("da39a3ee5e6b4b0d3255bfef95601890afd80709");
    for target in [
        ParallelDownloadTarget::Name {
            bucket: BucketName::new("bucket").unwrap(),
            name: "name".into(),
        },
        ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
    ] {
        let mut reader = client
            .files()
            .parallel_download(target, ParallelDownloadOptions::default())
            .await
            .unwrap();
        assert_eq!(reader.verification(), Verification::Verified);
        assert!(reader.next().await.is_none());
    }
}

#[tokio::test]
async fn empty_object_rejects_incorrect_checksum() {
    let (client, mock) = setup().await;
    *mock.empty.lock().unwrap() = true;
    *mock.empty_200.lock().unwrap() = true;
    *mock.checksum.lock().unwrap() = Some("03de6c570bfe24bfc328ccd7ca46b76eadaf4334");
    for target in [
        ParallelDownloadTarget::Name {
            bucket: BucketName::new("bucket").unwrap(),
            name: "name".into(),
        },
        ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
    ] {
        let result = client
            .files()
            .parallel_download(target, ParallelDownloadOptions::default())
            .await;
        let Err(error) = result else {
            panic!("empty checksum mismatch must fail during setup")
        };
        assert_eq!(error.kind(), crate::ErrorKind::ChecksumMismatch);
    }
}

#[tokio::test(start_paused = true)]
async fn parallel_retry_progress_does_not_double_count() {
    let (client, mock) = setup().await;
    *mock.short_once.lock().unwrap() = true;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let output = calls.clone();
    let mut reader = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Id(FileId::new("pinned-id").unwrap()),
            ParallelDownloadOptions::default()
                .with_chunk_size(2)
                .with_concurrency(1)
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(bytes, b"abcde");
    let values = calls.lock().unwrap();
    assert_eq!(values.last(), Some(&(5, Some(5))));
    assert!(values.iter().all(|(done, _)| *done <= 5));
    let requests = mock.calls.lock().unwrap();
    assert_eq!(
        requests
            .iter()
            .filter(|(_, _, range)| range.as_deref() == Some("bytes=2-3"))
            .count(),
        2
    );
}

#[tokio::test]
async fn middle_range_416_must_not_return_short_success() {
    let (client, mock) = setup().await;
    *mock.middle_416.lock().unwrap() = true;
    *mock.checksum.lock().unwrap() = Some("none");
    let mut reader = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Name {
                bucket: BucketName::new("bucket").unwrap(),
                name: "name".into(),
            },
            ParallelDownloadOptions::default().with_chunk_size(2),
        )
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.next().await {
        match chunk {
            Ok(chunk) => bytes.extend_from_slice(&chunk),
            Err(error) => {
                assert_eq!(
                    error.kind(),
                    crate::ErrorKind::StreamIo,
                    "a short chunk must fail with a range StreamIo error, got: {error}"
                );
                return;
            }
        }
    }
    panic!("download ended successfully with short bytes: {bytes:?}");
}

#[tokio::test]
async fn initial_416_without_total_must_fail() {
    let (client, mock) = setup().await;
    *mock.missing_total_416.lock().unwrap() = true;
    let result = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Name {
                bucket: BucketName::new("bucket").unwrap(),
                name: "name".into(),
            },
            ParallelDownloadOptions::default(),
        )
        .await;
    let error = match result {
        Ok(_) => panic!("416 without a total must fail"),
        Err(error) => error,
    };
    assert_eq!(
        error.kind(),
        crate::ErrorKind::StreamIo,
        "a no-total 416 must fail with a range StreamIo error, got: {error}"
    );
}

#[tokio::test]
async fn parallel_head_rejects_unusable_size_and_metadata_without_fetching_chunks() {
    #[derive(Debug)]
    struct InvalidHead {
        headers: Vec<(&'static str, &'static str)>,
    }
    impl HttpTransport for InvalidHead {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::from_static(include_bytes!(
                    "../../tests/fixtures/v4/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            assert_eq!(request.method(), Method::HEAD);
            assert!(!request.headers().contains_key("range"));
            let mut response = Response::builder();
            for (name, value) in &self.headers {
                response = response.header(*name, *value);
            }
            Box::pin(async move {
                let empty: ResponseBody = Box::pin(futures_util::stream::empty());
                Ok(response.body(empty).unwrap())
            })
        }
    }
    for (headers, kind, message) in [
        (
            vec![],
            crate::ErrorKind::StreamIo,
            "missing or invalid Content-Length",
        ),
        (
            vec![("content-length", "+5")],
            crate::ErrorKind::StreamIo,
            "missing or invalid Content-Length",
        ),
        (
            vec![("content-length", "9223372036854775808")],
            crate::ErrorKind::StreamIo,
            "file length exceeds supported range",
        ),
        (
            vec![("content-length", "0"), ("x-bz-info-%zz", "value")],
            crate::ErrorKind::Serialization,
            "invalid file-info header name",
        ),
        (
            vec![("content-length", "0"), ("x-bz-info-valid", "%zz")],
            crate::ErrorKind::Serialization,
            "invalid file-info header value",
        ),
    ] {
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(Arc::new(InvalidHead { headers })),
        )
        .await
        .unwrap();
        let error = client
            .files()
            .parallel_download(
                ParallelDownloadTarget::Id(FileId::new("id").unwrap()),
                ParallelDownloadOptions::default(),
            )
            .await
            .err()
            .expect("malformed HEAD must fail");
        assert_eq!(error.kind(), kind);
        assert!(error.to_string().contains(message), "{error}");
    }

    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(InvalidHead {
            headers: vec![("content-length", "9223372036854775807")],
        })),
    )
    .await
    .unwrap();
    let reader = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Id(FileId::new("id").unwrap()),
            ParallelDownloadOptions::default(),
        )
        .await
        .expect("the largest representable object can be opened");
    assert_eq!(reader.metadata().content_length, i64::MAX as u64);
}

#[tokio::test]
async fn exhausted_parallel_chunk_budget_does_not_issue_another_request() {
    let (client, mock) = setup().await;
    let error =
        super::fetch_pinned_chunk(client, FileId::new("pinned-id").unwrap(), 0, 1, 2, None, 20)
            .await
            .unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::StreamIo);
    assert!(
        error
            .to_string()
            .contains("parallel download retry budget exhausted")
    );
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[test]
fn parallel_metadata_rejects_checksums_that_are_short_or_not_hexadecimal() {
    for sha1 in ["abc", "z012345678901234567890123456789012345678"] {
        let mut headers = http::HeaderMap::new();
        headers.insert(
            http::header::CONTENT_LENGTH,
            http::HeaderValue::from_static("5"),
        );
        headers.insert("x-bz-content-sha1", http::HeaderValue::from_static(sha1));
        let mut metadata = super::head_metadata(&headers, FileId::new("pinned-id").unwrap())
            .expect("invalid checksum must not prevent reading metadata");
        assert_eq!(metadata.content_sha1, None);
        metadata
            .file_info
            .insert("large_file_sha1".into(), sha1.into());
        assert_eq!(super::checksum(&metadata), None);
    }
}

#[tokio::test(start_paused = true)]
async fn short_parallel_chunk_on_the_last_attempt_returns_its_io_error() {
    let (client, mock) = setup().await;
    *mock.short_once.lock().unwrap() = true;
    let start = tokio::time::Instant::now();
    let error =
        super::fetch_pinned_chunk(client, FileId::new("pinned-id").unwrap(), 2, 3, 5, None, 19)
            .await
            .unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::StreamIo);
    assert!(
        error
            .to_string()
            .contains("download ended before Content-Length"),
        "{error}"
    );
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
    assert!(start.elapsed() >= std::time::Duration::from_secs(1));
}

#[tokio::test]
async fn pinned_chunk_rejects_a_shorter_result_than_its_planned_range() {
    let (client, mock) = setup().await;
    let error =
        super::fetch_pinned_chunk(client, FileId::new("pinned-id").unwrap(), 4, 5, 5, None, 0)
            .await
            .unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::StreamIo);
    assert!(
        error.to_string().contains("chunk length mismatch"),
        "{error}"
    );
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn single_chunk_parallel_download_reports_checksum_mismatch_on_the_stream() {
    let (client, mock) = setup().await;
    *mock.checksum.lock().unwrap() = Some("0000000000000000000000000000000000000000");
    let mut reader = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Name {
                bucket: BucketName::new("bucket").unwrap(),
                name: "name".into(),
            },
            ParallelDownloadOptions::default().with_chunk_size(5),
        )
        .await
        .expect("opening the stream must return metadata before verification");
    assert_eq!(reader.metadata().content_length, 5);
    assert_eq!(
        reader.next().await.unwrap().unwrap_err().kind(),
        crate::ErrorKind::ChecksumMismatch
    );
    assert!(reader.next().await.is_none());
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn pinned_chunk_with_one_attempt_left_returns_the_service_failure() {
    let (client, mock) = setup().await;
    *mock.failing_requests.lock().unwrap() = 1;
    let error =
        super::fetch_pinned_chunk(client, FileId::new("pinned-id").unwrap(), 2, 3, 5, None, 19)
            .await
            .unwrap_err();
    assert_eq!(error.status(), Some(503));
    assert_eq!(error.b2_code(), Some("service_unavailable"));
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn initial_chunk_cannot_retry_after_using_the_full_request_budget() {
    let (client, mock) = setup().await;
    *mock.failing_requests.lock().unwrap() = 19;
    *mock.short_initial_range.lock().unwrap() = true;
    let error = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Name {
                bucket: BucketName::new("bucket").unwrap(),
                name: "name".into(),
            },
            ParallelDownloadOptions::default().with_chunk_size(2),
        )
        .await
        .err()
        .expect("an incomplete response must fail after the last request");
    assert_eq!(error.kind(), crate::ErrorKind::StreamIo);
    assert!(
        error
            .to_string()
            .contains("download ended before Content-Length"),
        "{error}"
    );
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 20);
    assert!(calls.iter().all(|call| call.1 == "/file/bucket/name"));
}

#[test]
fn parallel_target_debug_distinguishes_redacted_name_and_id() {
    let named = ParallelDownloadTarget::Name {
        bucket: BucketName::new("private-bucket").unwrap(),
        name: "private-object".into(),
    };
    let pinned = ParallelDownloadTarget::Id(FileId::new("private-file-id").unwrap());
    assert_eq!(format!("{named:?}"), "Name([REDACTED])");
    assert_eq!(format!("{pinned:?}"), "Id([REDACTED])");
}
