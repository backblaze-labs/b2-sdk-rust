#![cfg(feature = "unstable-data-plane")]
//! Single-upload contracts through a scripted transport.
use b2_sdk::files::upload::UploadOptions;
use b2_sdk::transport::{BoxFuture, HttpTransport, RequestBody, TransportError};
use b2_sdk::types::BucketId;
use b2_sdk::{Client, ClientOptions};
use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;
use http::{Request, Response};
use std::sync::{Arc, Mutex};

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn legacy_reopen_signature_supports_multipart_retry() {
    use b2_sdk::UploadBody;
    use b2_sdk::transport::{ScriptedFailure, Simulator};

    #[derive(Clone)]
    struct LegacyBody(Bytes);
    impl UploadBody for LegacyBody {
        fn len(&self) -> Option<u64> {
            Some(self.0.len() as u64)
        }
        fn replayable(&self) -> bool {
            true
        }
        fn reopen(&self) -> Option<Arc<dyn UploadBody>> {
            Some(Arc::new(self.clone()))
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            let bytes = self.0.clone();
            Box::pin(async move {
                let chunks = vec![
                    Ok(bytes.slice(..2_000_000)),
                    Ok(bytes.slice(2_000_000..5_000_000)),
                    Ok(bytes.slice(5_000_000..)),
                ];
                Ok(Box::pin(futures_util::stream::iter(chunks)) as RequestBody)
            })
        }
    }

    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_upload_part",
        1,
        503,
        "service_unavailable",
        "busy",
    )]);
    let bucket = sim.seed("legacy-reopen");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let result = client
        .files()
        .upload(
            &bucket,
            "legacy",
            LegacyBody(Bytes::from(vec![7; 5_000_001])),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1)
                .with_resume(false),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&3));
    let mut reader = client
        .files()
        .download_by_id(
            &result.file_id,
            b2_sdk::files::download::DownloadOptions::default(),
        )
        .await
        .unwrap();
    let mut actual = Vec::new();
    while let Some(chunk) = reader.next().await {
        actual.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(actual, vec![7; 5_000_001]);
}

#[cfg(feature = "simulator")]
fn run_without_temp_space(test_name: &str) -> bool {
    if std::env::var_os("B2_NO_TEMP_SPACE_CHILD").is_some() {
        return true;
    }
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("no-such-directory");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test_name, "--nocapture"])
        .env("B2_NO_TEMP_SPACE_CHILD", "1")
        .env("TMPDIR", missing)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "child failed without temp space:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn replayable_oversized_chunk_uploads_without_temp_space() {
    use b2_sdk::transport::Simulator;
    if !run_without_temp_space("replayable_oversized_chunk_uploads_without_temp_space") {
        return;
    }
    let sim = Simulator::new();
    let bucket = sim.seed("replayable-no-temp");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let result = client
        .files()
        .upload(
            &bucket,
            "large",
            Bytes::from(vec![7; 5_000_001]),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(false),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn tiny_unknown_stream_uploads_without_temp_space() {
    use b2_sdk::transport::Simulator;
    if !run_without_temp_space("tiny_unknown_stream_uploads_without_temp_space") {
        return;
    }
    let sim = Simulator::new();
    let bucket = sim.seed("unknown-no-temp");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let body = b2_sdk::UploadStream::new(futures_util::stream::once(async {
        Ok(Bytes::from_static(b"hello"))
    }));
    let result = client
        .files()
        .upload(
            &bucket,
            "tiny",
            body,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(false),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 5);
}

#[cfg(feature = "simulator")]
async fn assert_multipart_retry_at_nonzero_offset<B: b2_sdk::UploadBody>(
    name: &str,
    body: B,
    expected: &[u8],
) {
    use b2_sdk::files::download::DownloadOptions;
    use b2_sdk::transport::{ScriptedFailure, Simulator};
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_upload_part",
        2,
        503,
        "service_unavailable",
        "busy",
    )]);
    let bucket = sim.seed(name);
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let result = client
        .files()
        .upload(
            &bucket,
            name,
            body,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1)
                .with_resume(false),
        )
        .await
        .unwrap();
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&3));
    let mut downloaded = client
        .files()
        .download_by_id(&result.file_id, DownloadOptions::default())
        .await
        .unwrap();
    let mut actual = Vec::new();
    while let Some(chunk) = downloaded.next().await {
        actual.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(actual, expected);
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn bytes_multipart_retry_reads_second_part_from_nonzero_offset() {
    let mut bytes = vec![7; 5_000_000];
    bytes.push(9);
    assert_multipart_retry_at_nonzero_offset(
        "bytes-range-retry",
        Bytes::from(bytes.clone()),
        &bytes,
    )
    .await;
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn upload_file_multipart_retry_reads_second_part_from_nonzero_offset() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    let mut bytes = vec![7; 5_000_000];
    bytes.push(9);
    std::fs::write(&path, &bytes).unwrap();
    let body = b2_sdk::files::upload::UploadFile::open(&path)
        .await
        .unwrap();
    assert_multipart_retry_at_nonzero_offset("file-range-retry", body, &bytes).await;
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn range_read_error_is_stream_io_without_retry() {
    use b2_sdk::UploadBody;
    use b2_sdk::files::upload::ReplayableSource;
    use b2_sdk::transport::Simulator;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct CountAttempts(Simulator, Arc<AtomicUsize>);
    impl HttpTransport for CountAttempts {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.0.execute(request)
        }
        fn execute_upload(
            &self,
            request: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.1.fetch_add(1, Ordering::SeqCst);
            self.0.execute_upload(request)
        }
    }

    #[derive(Clone)]
    struct FailingRange(Arc<AtomicUsize>);
    impl UploadBody for FailingRange {
        fn len(&self) -> Option<u64> {
            Some(5_000_001)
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
            Box::pin(async {
                Ok(Box::pin(futures_util::stream::once(async {
                    Ok(Bytes::from(vec![7; 5_000_001]))
                })) as RequestBody)
            })
        }
    }
    impl ReplayableSource for FailingRange {
        fn open_range(
            &self,
            _offset: u64,
            _length: u64,
        ) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(Box::pin(futures_util::stream::iter([
                    Ok(Bytes::from(vec![7; 1024])),
                    Err(std::io::Error::other("range read failed")),
                ])) as RequestBody)
            })
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("range-read-error");
    let attempts = Arc::new(AtomicUsize::new(0));
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(CountAttempts(sim, attempts.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let opens = Arc::new(AtomicUsize::new(0));
    let error = client
        .files()
        .upload(
            &bucket,
            "error",
            FailingRange(opens.clone()),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1)
                .with_resume(false),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert_eq!(
        std::error::Error::source(&error).unwrap().to_string(),
        "range read failed"
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert_eq!(
        opens.load(Ordering::SeqCst),
        attempts.load(Ordering::SeqCst)
    );
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn replayable_multipart_retry_reopens_source() {
    use b2_sdk::UploadBody;
    use b2_sdk::files::upload::ReplayableSource;
    use b2_sdk::transport::{ScriptedFailure, Simulator};
    #[derive(Clone)]
    struct ReplayBody(
        Arc<std::sync::atomic::AtomicUsize>,
        Arc<Mutex<Vec<(u64, u64)>>>,
    );
    impl UploadBody for ReplayBody {
        fn len(&self) -> Option<u64> {
            Some(5_000_001)
        }
        fn replayable(&self) -> bool {
            true
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async {
                Ok(Box::pin(futures_util::stream::iter([
                    Ok(Bytes::from(vec![7; 5_000_000])),
                    Ok(Bytes::from_static(b"x")),
                ])) as RequestBody)
            })
        }
        fn reopen(&self) -> Option<Arc<dyn UploadBody>> {
            Some(Arc::new(self.clone()))
        }
        fn range_source(&self) -> Option<Arc<dyn ReplayableSource>> {
            Some(Arc::new(self.clone()))
        }
    }
    impl ReplayableSource for ReplayBody {
        fn open_range(
            &self,
            offset: u64,
            length: u64,
        ) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            self.1.lock().unwrap().push((offset, length));
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                let bytes = if offset == 0 {
                    Bytes::from(vec![7; length as usize])
                } else {
                    Bytes::from_static(b"x")
                };
                Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
            })
        }
    }
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_upload_part",
        1,
        503,
        "service_unavailable",
        "busy",
    )]);
    let bucket = sim.seed("reopen-multipart");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ranges = Arc::new(Mutex::new(Vec::new()));
    client
        .files()
        .upload(
            &bucket,
            "retry",
            ReplayBody(opens.clone(), ranges.clone()),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1)
                .with_resume(false),
        )
        .await
        .unwrap();
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&3));
    assert!(
        opens.load(std::sync::atomic::Ordering::SeqCst) >= 4,
        "each retry must reopen the source after the prehash read"
    );
    assert!(ranges.lock().unwrap().contains(&(5_000_000, 1)));
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn single_pass_multipart_retry_uses_trailing_sha1() {
    use b2_sdk::UploadBody;
    use b2_sdk::transport::{ScriptedFailure, Simulator};
    #[derive(Debug)]
    struct AssertTrailing(Simulator);
    impl HttpTransport for AssertTrailing {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.0.execute(request)
        }
        fn execute_upload(
            &self,
            request: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            assert_eq!(request.headers()["x-bz-content-sha1"], "hex_digits_at_end");
            assert!(
                request.headers()["content-length"]
                    .to_str()
                    .unwrap()
                    .parse::<usize>()
                    .unwrap()
                    >= 41
            );
            self.0.execute_upload(request)
        }
    }
    struct StreamBody(Mutex<Option<RequestBody>>);
    impl UploadBody for StreamBody {
        fn len(&self) -> Option<u64> {
            Some(5_000_001)
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            Box::pin(async move {
                self.0.lock().unwrap().take().ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::AlreadyExists, "stream reopened")
                })
            })
        }
    }
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_upload_part",
        1,
        503,
        "service_unavailable",
        "busy",
    )]);
    let bucket = sim.seed("single-pass-trailing");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(AssertTrailing(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let stream: RequestBody = Box::pin(futures_util::stream::iter([
        Ok(Bytes::from(vec![7; 5_000_000])),
        Ok(Bytes::from_static(b"x")),
    ]));
    let result = client
        .files()
        .upload(
            &bucket,
            "retry",
            StreamBody(Mutex::new(Some(stream))),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1)
                .with_resume(false),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&3));
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn replayable_retry_reopen_failure_returns_error() {
    use b2_sdk::UploadBody;
    use b2_sdk::files::upload::ReplayableSource;
    use b2_sdk::transport::{ScriptedFailure, Simulator};
    #[derive(Clone)]
    struct FailsOnRetry(Arc<std::sync::atomic::AtomicUsize>);
    impl UploadBody for FailsOnRetry {
        fn len(&self) -> Option<u64> {
            Some(5_000_001)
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
            let count = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                if count == 3 {
                    return Err(std::io::Error::other("reopen failed"));
                }
                Ok(Box::pin(futures_util::stream::iter([
                    Ok(Bytes::from(vec![7; 5_000_000])),
                    Ok(Bytes::from_static(b"x")),
                ])) as RequestBody)
            })
        }
    }
    impl ReplayableSource for FailsOnRetry {
        fn open_range(
            &self,
            offset: u64,
            length: u64,
        ) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            let count = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                if count == 3 {
                    return Err(std::io::Error::other("reopen failed"));
                }
                let bytes = if offset == 0 {
                    Bytes::from(vec![7; length as usize])
                } else {
                    Bytes::from_static(b"x")
                };
                Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
            })
        }
    }
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_upload_part",
        1,
        503,
        "service_unavailable",
        "busy",
    )]);
    let bucket = sim.seed("reopen-failure");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "retry",
            FailsOnRetry(Arc::new(std::sync::atomic::AtomicUsize::new(0))),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1)
                .with_resume(false),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert!(error.to_string().contains("reopening upload body failed"));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn changed_replayable_range_fails_as_checksum_mismatch_without_retry() {
    use b2_sdk::UploadBody;
    use b2_sdk::files::upload::ReplayableSource;
    use b2_sdk::transport::Simulator;
    #[derive(Clone)]
    struct ChangedRange(Arc<std::sync::atomic::AtomicUsize>);
    impl UploadBody for ChangedRange {
        fn len(&self) -> Option<u64> {
            Some(5_000_001)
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
            Box::pin(async {
                Ok(Box::pin(futures_util::stream::iter([
                    Ok(Bytes::from(vec![7; 5_000_000])),
                    Ok(Bytes::from_static(b"x")),
                ])) as RequestBody)
            })
        }
    }
    impl ReplayableSource for ChangedRange {
        fn open_range(
            &self,
            _offset: u64,
            length: u64,
        ) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::once(async move {
                    Ok(Bytes::from(vec![8; length as usize]))
                })) as RequestBody)
            })
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("changed-range");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let error = client
        .files()
        .upload(
            &bucket,
            "changed",
            ChangedRange(opens.clone()),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1)
                .with_resume(false),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[derive(Debug, Default)]
struct UploadMock {
    api: Mutex<Vec<(String, serde_json::Value)>>,
    uploads: Mutex<Vec<(String, http::HeaderMap, Bytes)>>,
    upload_attempts: Mutex<usize>,
    responses: Mutex<std::collections::VecDeque<(u16, String, Option<String>)>>,
    authorize_count: Mutex<usize>,
    diagnostic_echo: Mutex<Option<String>>,
    endpoint: Mutex<Option<String>>,
    next_endpoint_bucket: Mutex<Option<&'static str>>,
    response_length: Option<u64>,
    stall: std::sync::atomic::AtomicBool,
    started: tokio::sync::Notify,
}
impl HttpTransport for UploadMock {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let path = request.uri().path().to_owned();
        let body = if path.ends_with("b2_authorize_account") {
            *self.authorize_count.lock().unwrap() += 1;
            include_str!("../src/transport/fixtures/authorize_account_master.json").to_owned()
        } else if path.ends_with("b2_get_upload_url") {
            self.api
                .lock()
                .unwrap()
                .push((path, serde_json::from_slice(request.body()).unwrap()));
            let n = self.api.lock().unwrap().len();
            let url = self.endpoint.lock().unwrap().clone().unwrap_or_else(|| {
                format!("https://pod-000-1000-00.backblaze.com/upload/file/{n}")
            });
            let bucket = self
                .next_endpoint_bucket
                .lock()
                .unwrap()
                .take()
                .unwrap_or("4a48fe8875c6214145260818");
            serde_json::json!({"bucketId":bucket, "uploadUrl":url, "authorizationToken":"upload-token-canary"}).to_string()
        } else {
            panic!("unexpected API request: {path}");
        };
        Box::pin(async move { Ok(Response::new(Bytes::from(body))) })
    }
    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async move {
            *self.upload_attempts.lock().unwrap() += 1;
            if self.stall.load(std::sync::atomic::Ordering::SeqCst) {
                self.started.notify_one();
                std::future::pending::<()>().await;
            }
            let (parts, mut stream) = request.into_parts();
            let mut body = BytesMut::new();
            while let Some(chunk) = stream.next().await {
                body.extend_from_slice(&chunk.map_err(|e| TransportError::new(e.to_string()))?);
            }
            let stored_length = if parts.headers["x-bz-content-sha1"] == "hex_digits_at_end" {
                body.len() - 40
            } else {
                body.len()
            };
            self.uploads.lock().unwrap().push((
                parts.uri.to_string(),
                parts.headers,
                body.freeze(),
            ));
            let (status, message, retry_after) = self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or((200, String::new(), None));
            if status == 0 {
                return Err(TransportError::outcome_unknown(message));
            }
            if status != 200 {
                let echo = self.diagnostic_echo.lock().unwrap().clone();
                let request_id = echo.as_deref().unwrap_or("req-123");
                let code = echo.as_deref().unwrap_or("bad_request");
                let mut response = Response::builder()
                    .status(status)
                    .header("x-bz-request-id", request_id);
                if let Some(value) = retry_after {
                    response = response.header("retry-after", value);
                }
                return Ok(response
                    .body(Bytes::from(
                        serde_json::json!({"code":code, "message":message, "status":status})
                            .to_string(),
                    ))
                    .unwrap());
            }
            let mut response: serde_json::Value =
                serde_json::from_str(include_str!("fixtures/v4/upload_file.json")).unwrap();
            response["contentLength"] = self.response_length.unwrap_or(stored_length as u64).into();
            Ok(Response::new(Bytes::from(response.to_string())))
        })
    }
}

#[tokio::test]
async fn upload_small_file_returns_version() {
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let version = client
        .files()
        .upload(
            &bucket,
            "dir/a b.txt",
            Bytes::from_static(b"abc"),
            UploadOptions::default().with_content_type("text/plain"),
        )
        .await
        .unwrap();
    assert_eq!(
        version.whole_file_verification(),
        b2_sdk::files::upload::UploadVerification::Verified
    );
    assert_eq!(version.file_name, "dir/a b.txt");
    assert_eq!(version.content_length, 3);
    assert_eq!(
        version.file_id.as_str(),
        "4_z4a48fe8875c6214145260818_f000000000000000a_d20261101_m000000_c000_v0001000_t0000"
    );
    assert_eq!(
        version.content_sha1,
        b2_sdk::types::ContentSha1::Digest(
            b2_sdk::types::Sha1Digest::from_hex("a9993e364706816aba3e25717850c26c9cd0d89d")
                .unwrap()
        )
    );
    assert_eq!(
        version
            .file_info
            .get("src_last_modified_millis")
            .map(String::as_str),
        Some("1761955200000")
    );
    assert_eq!(
        mock.api.lock().unwrap().as_slice(),
        &[(
            "/b2api/v4/b2_get_upload_url".into(),
            serde_json::json!({"bucketId":bucket})
        )]
    );
    let calls = mock.uploads.lock().unwrap();
    assert_eq!(calls.len(), 1);
    let (url, headers, body) = &calls[0];
    assert_eq!(url, "https://pod-000-1000-00.backblaze.com/upload/file/1");
    assert_eq!(headers["authorization"], "upload-token-canary");
    assert!(headers["authorization"].is_sensitive());
    assert_eq!(headers["x-bz-file-name"], "dir/a%20b.txt");
    assert_eq!(headers["content-length"], "3");
    assert_eq!(
        headers["x-bz-content-sha1"],
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    assert_eq!(body.as_ref(), b"abc");
}

#[tokio::test]
async fn upload_rejects_endpoint_for_another_bucket_before_sending_body() {
    let mock = Arc::new(UploadMock {
        next_endpoint_bucket: Mutex::new(Some("other-bucket")),
        ..UploadMock::default()
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let upload = || async {
        client
            .files()
            .upload(
                &bucket,
                "file",
                Bytes::from_static(b"abc"),
                UploadOptions::default(),
            )
            .await
    };

    let error = upload()
        .await
        .expect_err("the SDK accepted an upload endpoint for a different bucket");
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    assert!(error.to_string().contains("upload endpoint bucket ID"));
    assert!(!error.is_retryable());
    for output in [error.to_string(), format!("{error:?}")] {
        assert!(!output.contains("upload-token-canary"));
        assert!(!output.contains("https://pod-000-1000-00.backblaze.com/upload/file/1"));
    }
    assert_eq!(*mock.upload_attempts.lock().unwrap(), 0);
    assert_eq!(mock.api.lock().unwrap().len(), 1);

    // The next upload must fetch a fresh URL, proving the rejected URL never entered the pool.
    upload().await.unwrap();
    assert_eq!(mock.api.lock().unwrap().len(), 2);
    let uploads = mock.uploads.lock().unwrap();
    assert_eq!(uploads.len(), 1);
    assert_eq!(
        uploads[0].0,
        "https://pod-000-1000-00.backblaze.com/upload/file/2"
    );
}

#[tokio::test]
async fn upload_rejects_inconsistent_success_content_length() {
    for reported_length in [2, 4] {
        let mock = Arc::new(UploadMock {
            response_length: Some(reported_length),
            ..UploadMock::default()
        });
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(mock.clone()),
        )
        .await
        .unwrap();
        let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
        let error = client
            .files()
            .upload(
                &bucket,
                "file",
                Bytes::from_static(b"abc"),
                UploadOptions::default(),
            )
            .await
            .expect_err("upload succeeded with a contradictory response content length");
        assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
        assert!(error.to_string().contains("upload response content length"));
        assert!(!error.is_retryable());
        assert_eq!(*mock.upload_attempts.lock().unwrap(), 1);
        let uploads = mock.uploads.lock().unwrap();
        assert_eq!(uploads[0].2.as_ref(), b"abc");
    }
}

#[test]
fn upload_endpoint_debug_redacts_the_upload_token() {
    let response: b2_sdk::types::upload::UploadUrlResponse =
        serde_json::from_value(serde_json::json!({
            "bucketId":"4a48fe8875c6214145260818",
            "uploadUrl":"https://pod-000-1000-00.backblaze.com/upload/file",
            "authorizationToken":"upload-token-canary"
        }))
        .unwrap();
    assert!(!format!("{response:?}").contains("upload-token-canary"));
}

#[derive(Debug)]
struct TwoChunkBody;
impl b2_sdk::files::upload::UploadBody for TwoChunkBody {
    fn len(&self) -> Option<u64> {
        Some(3)
    }
    fn replayable(&self) -> bool {
        true
    }
    fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        Box::pin(async {
            let chunks = vec![Ok(Bytes::from_static(b"ab")), Ok(Bytes::from_static(b"c"))];
            Ok(Box::pin(futures_util::stream::iter(chunks)) as RequestBody)
        })
    }
}

#[tokio::test]
async fn upload_hex_digits_at_end_appends_sha1() {
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let result = client
        .files()
        .upload(
            &bucket,
            "dir/a b.txt",
            TwoChunkBody,
            UploadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::files::upload::UploadVerification::Verified
    );
    let uploads = mock.uploads.lock().unwrap();
    let (_, headers, body) = &uploads[0];
    assert_eq!(headers["content-length"], "43");
    assert_eq!(headers["x-bz-content-sha1"], "hex_digits_at_end");
    assert_eq!(
        body.as_ref(),
        b"abca9993e364706816aba3e25717850c26c9cd0d89d"
    );
}

#[tokio::test]
async fn upload_with_supplied_checksum_ignores_empty_chunks_after_the_final_byte() {
    struct KnownChecksum;
    impl b2_sdk::UploadBody for KnownChecksum {
        fn len(&self) -> Option<u64> {
            Some(3)
        }
        fn replayable(&self) -> bool {
            true
        }
        fn checksum(&self) -> Option<b2_sdk::types::Sha1Digest> {
            Some(
                b2_sdk::types::Sha1Digest::from_hex("a9993e364706816aba3e25717850c26c9cd0d89d")
                    .unwrap(),
            )
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            Box::pin(async {
                let stream: RequestBody = Box::pin(futures_util::stream::iter([
                    Ok(Bytes::from_static(b"a")),
                    Ok(Bytes::from_static(b"bc")),
                    Ok(Bytes::new()),
                ]));
                Ok(stream)
            })
        }
    }
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    client
        .files()
        .upload(&bucket, "object", KnownChecksum, UploadOptions::default())
        .await
        .unwrap();
    let uploads = mock.uploads.lock().unwrap();
    let (_, headers, body) = &uploads[0];
    assert_eq!(body.as_ref(), b"abc");
    assert_eq!(headers["content-length"], "3");
    assert_eq!(
        headers["x-bz-content-sha1"],
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
}

#[derive(Debug)]
struct FailingBody;
impl b2_sdk::files::upload::UploadBody for FailingBody {
    fn len(&self) -> Option<u64> {
        Some(3)
    }
    fn replayable(&self) -> bool {
        false
    }
    fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        Box::pin(async {
            let failure = std::io::Error::other("injected source read failure");
            Ok(Box::pin(futures_util::stream::once(async move { Err(failure) })) as RequestBody)
        })
    }
}

#[tokio::test]
async fn upload_body_read_error_surfaces_cause_without_retry() {
    use std::error::Error as _;
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let error = client
        .files()
        .upload(&bucket, "file", FailingBody, UploadOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert_eq!(
        error.source().unwrap().to_string(),
        "injected source read failure"
    );
    assert_eq!(*mock.upload_attempts.lock().unwrap(), 1);
}

#[tokio::test(start_paused = true)]
async fn upload_503_fetches_new_url_without_reauthorize() {
    assert_upload_renews_url(503, None).await;
}

#[tokio::test(start_paused = true)]
async fn busy_upload_renews_url_after_retry_after() {
    for status in [408, 503] {
        let start = tokio::time::Instant::now();
        assert_upload_renews_url(status, Some("3".into())).await;
        assert!(start.elapsed() >= std::time::Duration::from_secs(3));
    }
}

async fn assert_upload_renews_url(status: u16, retry_after: Option<String>) {
    let mock = Arc::new(UploadMock::default());
    mock.responses
        .lock()
        .unwrap()
        .push_back((status, "try again".into(), retry_after));
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    client
        .files()
        .upload(
            &bucket,
            "file",
            Bytes::from_static(b"abc"),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    let uploads = mock.uploads.lock().unwrap();
    assert_eq!(uploads.len(), 2);
    assert_ne!(uploads[0].0, uploads[1].0);
    assert_eq!(mock.api.lock().unwrap().len(), 2);
    assert_eq!(*mock.authorize_count.lock().unwrap(), 1);
}

#[tokio::test]
async fn upload_without_explicit_security_rejects_oversized_info() {
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "file",
            Bytes::new(),
            UploadOptions::default().with_file_info("a", "x".repeat(3000)),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(mock.api.lock().unwrap().is_empty());
    assert_eq!(*mock.upload_attempts.lock().unwrap(), 0);
}

#[tokio::test]
async fn upload_validates_encoded_info_limits_before_network() {
    use b2_sdk::encryption::SseCustomerKey;
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let base_name = "x";
    let normal_overhead = "X-Bz-File-Name".len() + 1 + "X-Bz-Info-a".len();
    let normal_at_limit =
        UploadOptions::default().with_file_info("a", "x".repeat(2048 - normal_overhead));
    client
        .files()
        .upload(&bucket, base_name, Bytes::new(), normal_at_limit)
        .await
        .unwrap();
    let before = *mock.upload_attempts.lock().unwrap();
    let api_before = mock.api.lock().unwrap().len();
    let too_long = UploadOptions::default().with_file_info("a", "x".repeat(2049 - normal_overhead));
    assert_eq!(
        client
            .files()
            .upload(&bucket, base_name, Bytes::new(), too_long)
            .await
            .unwrap_err()
            .kind(),
        b2_sdk::ErrorKind::InvalidConfig
    );
    assert_eq!(mock.api.lock().unwrap().len(), api_before);
    assert_eq!(*mock.upload_attempts.lock().unwrap(), before);
    let secure_overhead = "X-Bz-File-Name".len() + 1 + "X-Bz-Info-a".len();
    let secure_at_limit = UploadOptions::default()
        .with_customer_key(SseCustomerKey::new([1; 32]))
        .with_file_info("a", "x".repeat(2048 - secure_overhead));
    client
        .files()
        .upload(&bucket, base_name, Bytes::new(), secure_at_limit)
        .await
        .unwrap();
    let after_valid = *mock.upload_attempts.lock().unwrap();
    let api_before = mock.api.lock().unwrap().len();
    let secure_too_long = UploadOptions::default()
        .with_customer_key(SseCustomerKey::new([1; 32]))
        .with_file_info("a", "x".repeat(2049 - secure_overhead));
    assert_eq!(
        client
            .files()
            .upload(&bucket, base_name, Bytes::new(), secure_too_long)
            .await
            .unwrap_err()
            .kind(),
        b2_sdk::ErrorKind::InvalidConfig
    );
    assert_eq!(mock.api.lock().unwrap().len(), api_before);
    assert_eq!(*mock.upload_attempts.lock().unwrap(), after_valid);
    let mut ten = UploadOptions::default();
    for n in 0..10 {
        ten = ten.with_file_info(format!("field{n}"), "value");
    }
    client
        .files()
        .upload(&bucket, base_name, Bytes::new(), ten.clone())
        .await
        .unwrap();
    let after_ten = *mock.upload_attempts.lock().unwrap();
    let api_before = mock.api.lock().unwrap().len();
    assert_eq!(
        client
            .files()
            .upload(
                &bucket,
                base_name,
                Bytes::new(),
                ten.with_file_info("extra", "value")
            )
            .await
            .unwrap_err()
            .kind(),
        b2_sdk::ErrorKind::InvalidConfig
    );
    assert_eq!(before + 1, after_valid);
    assert_eq!(after_valid + 1, after_ten);
    assert_eq!(*mock.upload_attempts.lock().unwrap(), after_ten);
    assert_eq!(mock.api.lock().unwrap().len(), api_before);
}

#[tokio::test]
async fn upload_percent_encodes_metadata_values() {
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    client
        .files()
        .upload(
            &bucket,
            "dir/日本 a",
            Bytes::new(),
            UploadOptions::default().with_file_info("color", "雪 / blue"),
        )
        .await
        .unwrap();
    let uploads = mock.uploads.lock().unwrap();
    assert_eq!(uploads[0].1["x-bz-file-name"], "dir/%E6%97%A5%E6%9C%AC%20a");
    assert_eq!(uploads[0].1["x-bz-info-color"], "%E9%9B%AA%20%2F%20blue");
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn upload_through_simulator_stores_body_and_info() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("upload-test");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let result = client
        .files()
        .upload(
            &bucket,
            "dir/name",
            Bytes::from_static(b"abc"),
            UploadOptions::default().with_file_info("color", "blue sky"),
        )
        .await
        .unwrap();
    assert_eq!(result.file_name, "dir/name");
    assert_eq!(result.content_length, 3);
    assert_eq!(
        result.file_info.get("color").map(String::as_str),
        Some("blue sky")
    );
    assert_eq!(sim.calls().get("b2_upload_file"), Some(&1));
}

#[tokio::test(start_paused = true)]
async fn upload_file_source_reopens_and_streams_with_trailing_sha1() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    std::fs::write(&path, b"abc").unwrap();
    let body = b2_sdk::files::upload::UploadFile::open(&path)
        .await
        .unwrap();
    let mock = Arc::new(UploadMock::default());
    mock.responses
        .lock()
        .unwrap()
        .push_back((503, "try again".into(), None));
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    client
        .files()
        .upload(&bucket, "file", body, UploadOptions::default())
        .await
        .unwrap();
    let uploads = mock.uploads.lock().unwrap();
    assert_eq!(uploads.len(), 2);
    for (_, headers, body) in uploads.iter() {
        assert_eq!(headers["x-bz-content-sha1"], "hex_digits_at_end");
        assert_eq!(
            body.as_ref(),
            b"abca9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn upload_429_waits_and_reuses_the_same_url() {
    let mock = Arc::new(UploadMock::default());
    mock.responses
        .lock()
        .unwrap()
        .push_back((429, "slow down".into(), Some("3".into())));
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let started = tokio::time::Instant::now();
    client
        .files()
        .upload(
            &bucket,
            "file",
            Bytes::from_static(b"abc"),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    assert!(started.elapsed() >= std::time::Duration::from_secs(3));
    let uploads = mock.uploads.lock().unwrap();
    assert_eq!(uploads.len(), 2);
    assert_eq!(uploads[0].0, uploads[1].0);
    assert_eq!(mock.api.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn upload_exhausts_five_urls_without_reauthorize() {
    let mock = Arc::new(UploadMock::default());
    for _ in 0..6 {
        mock.responses
            .lock()
            .unwrap()
            .push_back((503, "try again".into(), None));
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    assert_eq!(
        client
            .files()
            .upload(&bucket, "file", Bytes::new(), UploadOptions::default())
            .await
            .unwrap_err()
            .status(),
        Some(503)
    );
    assert_eq!(mock.api.lock().unwrap().len(), 5);
    assert_eq!(*mock.upload_attempts.lock().unwrap(), 5);
    assert_eq!(*mock.authorize_count.lock().unwrap(), 1);
}

#[tokio::test(start_paused = true)]
async fn upload_token_conflict_renews_and_checksum_error_does_not() {
    for (message, retries) in [
        ("more than one upload using auth token", true),
        ("Sha1 did not match data received", false),
    ] {
        let mock = Arc::new(UploadMock::default());
        mock.responses
            .lock()
            .unwrap()
            .push_back((400, message.into(), None));
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(mock.clone()),
        )
        .await
        .unwrap();
        let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
        let result = client
            .files()
            .upload(&bucket, "file", Bytes::new(), UploadOptions::default())
            .await;
        if retries {
            assert!(result.is_ok());
            assert_eq!(mock.api.lock().unwrap().len(), 2);
        } else {
            assert_eq!(
                result.unwrap_err().kind(),
                b2_sdk::ErrorKind::ChecksumMismatch
            );
            assert_eq!(mock.api.lock().unwrap().len(), 1);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn upload_outcome_unknown_renews_url() {
    let mock = Arc::new(UploadMock::default());
    mock.responses
        .lock()
        .unwrap()
        .push_back((0, "connection closed".into(), None));
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    client
        .files()
        .upload(&bucket, "file", Bytes::new(), UploadOptions::default())
        .await
        .unwrap();
    assert_eq!(mock.api.lock().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn upload_reuses_successful_url_but_discards_failed_url() {
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    for _ in 0..2 {
        client
            .files()
            .upload(&bucket, "file", Bytes::new(), UploadOptions::default())
            .await
            .unwrap();
    }
    assert_eq!(
        mock.api.lock().unwrap().len(),
        1,
        "successful URL is returned to the pool"
    );
    mock.responses
        .lock()
        .unwrap()
        .push_back((503, "try again".into(), None));
    client
        .files()
        .upload(&bucket, "file", Bytes::new(), UploadOptions::default())
        .await
        .unwrap();
    let uploads = mock.uploads.lock().unwrap();
    assert_eq!(uploads[0].0, uploads[1].0);
    assert_eq!(uploads[1].0, uploads[2].0);
    assert_ne!(uploads[2].0, uploads[3].0);
    assert_eq!(mock.api.lock().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn upload_transport_error_does_not_expose_token() {
    let mock = Arc::new(UploadMock::default());
    for _ in 0..5 {
        mock.responses
            .lock()
            .unwrap()
            .push_back((0, "upload-token-canary".into(), None));
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let error = client
        .files()
        .upload(&bucket, "file", Bytes::new(), UploadOptions::default())
        .await
        .unwrap_err();
    assert!(!format!("{error:?} {error}").contains("upload-token-canary"));
}

#[test]
fn upload_endpoint_debug_hides_query_credentials_and_preserves_path() {
    let response: b2_sdk::types::upload::UploadUrlResponse =
        serde_json::from_value(serde_json::json!({
            "bucketId":"4a48fe8875c6214145260818",
            "uploadUrl":"https://pod-000-1000-00.backblaze.com/upload?Authorization=url-secret-canary",
            "authorizationToken":"upload-token-canary"
        }))
        .unwrap();
    let debug = format!("{response:?}");
    assert!(debug.contains("pod-000-1000-00.backblaze.com/upload"));
    assert!(!debug.contains("url-secret-canary"));
    assert!(!debug.contains("upload-token-canary"));
}

#[tokio::test]
async fn upload_rejects_lookalike_host_before_sending_token() {
    let mock = Arc::new(UploadMock::default());
    *mock.endpoint.lock().unwrap() = Some("https://pod.backblaze.com.evil.invalid/upload".into());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let error = client
        .files()
        .upload(&bucket, "file", Bytes::new(), UploadOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidUrlHost);
    assert_eq!(*mock.upload_attempts.lock().unwrap(), 0);
}

#[tokio::test]
async fn upload_drop_discards_the_inflight_url_and_future_is_send() {
    use std::sync::atomic::Ordering;
    fn assert_send<T: Send>(_: &T) {}
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    client
        .files()
        .upload(&bucket, "first", Bytes::new(), UploadOptions::default())
        .await
        .unwrap();
    mock.stall.store(true, Ordering::SeqCst);
    let task_client = client.clone();
    let task_bucket = bucket.clone();
    let task = async move {
        task_client
            .files()
            .upload(
                &task_bucket,
                "second",
                Bytes::new(),
                UploadOptions::default(),
            )
            .await
    };
    assert_send(&task);
    let handle = tokio::spawn(task);
    mock.started.notified().await;
    handle.abort();
    assert!(handle.await.unwrap_err().is_cancelled());
    mock.stall.store(false, Ordering::SeqCst);
    client
        .files()
        .upload(&bucket, "third", Bytes::new(), UploadOptions::default())
        .await
        .unwrap();
    assert_eq!(mock.api.lock().unwrap().len(), 2);
    let uploads = mock.uploads.lock().unwrap();
    assert_ne!(uploads[0].0, uploads[1].0);
}

struct SinglePass;
impl b2_sdk::files::upload::UploadBody for SinglePass {
    fn len(&self) -> Option<u64> {
        Some(1)
    }
    fn replayable(&self) -> bool {
        false
    }
    fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        Box::pin(async {
            Ok(Box::pin(futures_util::stream::once(async {
                Ok(Bytes::from_static(b"x"))
            })) as RequestBody)
        })
    }
}
#[tokio::test]
async fn upload_non_replayable_fails_once_even_on_retryable_status() {
    let mock = Arc::new(UploadMock::default());
    mock.responses
        .lock()
        .unwrap()
        .push_back((503, "try again".into(), None));
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let error = client
        .files()
        .upload(&bucket, "file", SinglePass, UploadOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::NonReplayableUpload);
    assert_eq!(error.status(), Some(503));
    assert!(!error.is_retryable());
    let source = std::error::Error::source(&error)
        .and_then(|cause| cause.downcast_ref::<b2_sdk::Error>())
        .expect("original failure retained");
    assert_eq!(source.status(), Some(503));
    assert!(source.is_retryable());
    assert_eq!(*mock.upload_attempts.lock().unwrap(), 1);
    assert_eq!(mock.api.lock().unwrap().len(), 1);
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn upload_above_recommended_threshold_starts_large_file() {
    struct TooShortLarge;
    impl b2_sdk::files::upload::UploadBody for TooShortLarge {
        fn len(&self) -> Option<u64> {
            Some(100_000_001)
        }
        fn replayable(&self) -> bool {
            true
        }
        fn checksum(&self) -> Option<b2_sdk::types::Sha1Digest> {
            Some(b2_sdk::types::Sha1Digest([0; 20]))
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            Box::pin(async { Ok(Box::pin(futures_util::stream::empty()) as RequestBody) })
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("large-dispatch-test");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let result = client
        .files()
        .upload(&bucket, "large", TooShortLarge, UploadOptions::default())
        .await;
    assert!(result.is_err(), "short source cannot complete");
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_upload_file"), None);
}

#[cfg(feature = "simulator")]
#[derive(Debug)]
struct SmallPartSimulator(b2_sdk::transport::Simulator);
#[cfg(feature = "simulator")]
impl HttpTransport for SmallPartSimulator {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let authorize = request.uri().path().ends_with("b2_authorize_account");
        Box::pin(async move {
            let response = self.0.execute(request).await?;
            if !authorize {
                return Ok(response);
            }
            let (parts, bytes) = response.into_parts();
            let mut body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            body["apiInfo"]["storageApi"]["recommendedPartSize"] = serde_json::json!(5_000_000);
            Ok(Response::from_parts(parts, Bytes::from(body.to_string())))
        })
    }
    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        self.0.execute_upload(request)
    }
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn upload_above_threshold_finishes_two_parts_in_order() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("large-upload-test");
    let transport = Arc::new(SmallPartSimulator(sim.clone()));
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let body = Bytes::from(vec![42u8; 5_000_001]);
    let expected_sha1 =
        b2_sdk::types::Sha1Digest(<sha1::Sha1 as sha1::Digest>::digest(&body).into()).to_string();
    let result = client
        .files()
        .upload(
            &bucket,
            "large",
            body,
            UploadOptions::default().with_file_info("example", "value"),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
    assert_eq!(
        result.file_info.get("large_file_sha1"),
        Some(&expected_sha1)
    );
    assert_eq!(
        result.file_info.get("example").map(String::as_str),
        Some("value")
    );
    let calls = sim.calls();
    assert_eq!(calls.get("b2_start_large_file"), Some(&1));
    assert_eq!(calls.get("b2_upload_part"), Some(&2));
    assert_eq!(calls.get("b2_finish_large_file"), Some(&1));
    assert_eq!(calls.get("b2_cancel_large_file"), None);
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn multipart_rejects_a_source_that_changes_after_hashing() {
    struct ChangingBody(std::sync::atomic::AtomicUsize);
    impl b2_sdk::files::upload::UploadBody for ChangingBody {
        fn len(&self) -> Option<u64> {
            Some(5_000_001)
        }
        fn replayable(&self) -> bool {
            true
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            let n = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::once(async move {
                    Ok(Bytes::from(vec![n as u8; 5_000_001]))
                })) as RequestBody)
            })
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("changing-upload-test");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "changed",
            ChangingBody(std::sync::atomic::AtomicUsize::new(0)),
            UploadOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    assert_eq!(
        sim.calls().get("b2_cancel_large_file"),
        Some(&1),
        "calls: {:?}",
        sim.calls()
    );
}

#[tokio::test]
async fn upload_percent_encodes_metadata_names() {
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    client
        .files()
        .upload(
            &bucket,
            "file",
            Bytes::new(),
            UploadOptions::default().with_file_info("label / 雪%", "value"),
        )
        .await
        .unwrap();
    let uploads = mock.uploads.lock().unwrap();
    assert_eq!(
        uploads[0].1["x-bz-info-label%20%2f%20%e9%9b%aa%25"],
        "value"
    );
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn unknown_length_stream_dispatches_single_and_multipart_at_threshold() {
    struct Unknown(Bytes);
    impl b2_sdk::files::upload::UploadBody for Unknown {
        fn len(&self) -> Option<u64> {
            None
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            let bytes = self.0.clone();
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
            })
        }
    }
    for (size, large) in [(3, false), (5_000_000, false), (5_000_001, true)] {
        let sim = b2_sdk::transport::Simulator::new();
        let bucket = sim.seed("unknown-upload-test");
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new()
                .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        let result = client
            .files()
            .upload(
                &bucket,
                "stream",
                Unknown(Bytes::from(vec![42; size])),
                UploadOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(result.content_length, size as u64);
        if large {
            assert!(
                !result.file_info.contains_key("large_file_sha1"),
                "an unknown source has no caller-supplied whole-file checksum"
            );
        }
        assert_eq!(sim.calls().contains_key("b2_start_large_file"), large);
        assert_eq!(sim.calls().contains_key("b2_upload_file"), !large);
    }
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn unknown_length_single_upload_validates_digest_before_sending() {
    use sha1::{Digest, Sha1};

    for size in [3, 5_000_000] {
        let sim = b2_sdk::transport::Simulator::new();
        let bucket = sim.seed("unknown-single-checksum");
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new()
                .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        let bytes = Bytes::from(vec![42; size]);
        let stream = || b2_sdk::UploadStream::new(futures_util::stream::iter([Ok(bytes.clone())]));
        let error = client
            .files()
            .upload(
                &bucket,
                "invalid-checksum",
                stream(),
                UploadOptions::default().with_whole_file_sha1(b2_sdk::types::Sha1Digest([0; 20])),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
        assert_eq!(sim.calls().get("b2_get_upload_url"), None);
        assert_eq!(sim.calls().get("b2_start_large_file"), None);

        let digest = b2_sdk::types::Sha1Digest(Sha1::digest(&bytes).into());
        let result = client
            .files()
            .upload(
                &bucket,
                "matching-checksum",
                stream(),
                UploadOptions::default().with_whole_file_sha1(digest),
            )
            .await
            .unwrap();
        assert_eq!(result.content_length, size as u64);
        assert_eq!(
            result.whole_file_verification(),
            b2_sdk::UploadVerification::Verified
        );
        assert_eq!(sim.calls().get("b2_upload_file"), Some(&1));
        assert_eq!(sim.calls().get("b2_start_large_file"), None);
    }
}

#[tokio::test(start_paused = true)]
async fn upload_401_renews_upload_token_without_reauthorizing() {
    let mock = Arc::new(UploadMock::default());
    mock.responses
        .lock()
        .unwrap()
        .push_back((401, "bad upload token".into(), None));
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    client
        .files()
        .upload(&bucket, "file", Bytes::new(), UploadOptions::default())
        .await
        .unwrap();
    assert_eq!(mock.api.lock().unwrap().len(), 2);
    assert_eq!(*mock.authorize_count.lock().unwrap(), 1);
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn unknown_stream_read_failure_after_first_part_cancels() {
    struct BrokenAfterPart;
    impl b2_sdk::files::upload::UploadBody for BrokenAfterPart {
        fn len(&self) -> Option<u64> {
            None
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            Box::pin(async {
                let chunks = vec![
                    Ok(Bytes::from(vec![1; 5_000_001])),
                    Err(std::io::Error::other("source failed")),
                ];
                Ok(Box::pin(futures_util::stream::iter(chunks)) as RequestBody)
            })
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("unknown-failure-test");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let result = client
        .files()
        .upload(
            &bucket,
            "stream",
            BrokenAfterPart,
            UploadOptions::default().with_concurrency(1),
        )
        .await
        .unwrap_err();
    assert_eq!(result.kind(), b2_sdk::ErrorKind::StreamIo);
    assert!(!result.to_string().contains("unfinished file ID"));
    assert!(!result.to_string().contains("cleanup failed"));
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[cfg(feature = "simulator")]
#[derive(Debug)]
struct PoisonedPartEndpoint(SmallPartSimulator);
#[cfg(feature = "simulator")]
impl HttpTransport for PoisonedPartEndpoint {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let path = request.uri().path().to_owned();
        Box::pin(async move {
            let response = self.0.execute(request).await?;
            if !path.ends_with("b2_authorize_account") && !path.ends_with("b2_get_upload_part_url")
            {
                return Ok(response);
            }
            let (parts, data) = response.into_parts();
            let mut value: serde_json::Value = serde_json::from_slice(&data).unwrap();
            if path.ends_with("b2_authorize_account") {
                let api = &mut value["apiInfo"]["storageApi"];
                api["apiUrl"] = "https://api.backblazeb2.com".into();
                api["downloadUrl"] = "https://f000.backblazeb2.com".into();
                api["s3ApiUrl"] = "https://s3.backblazeb2.com".into();
            } else {
                value["uploadUrl"] = "https://pod.backblaze.com.attacker.invalid/part".into();
            }
            Ok(Response::from_parts(parts, Bytes::from(value.to_string())))
        })
    }
    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        self.0.execute_upload(request)
    }
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn multipart_rejects_lookalike_part_host_before_sending_token() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("part-host-test");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(PoisonedPartEndpoint(SmallPartSimulator(
                sim.clone(),
            ))))
            .with_api_base("https://api.backblazeb2.com"),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "large",
            Bytes::from(vec![7; 5_000_001]),
            UploadOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidUrlHost);
    assert_eq!(sim.calls().get("b2_upload_part"), None);
    assert_eq!(
        sim.calls().get("b2_cancel_large_file"),
        Some(&1),
        "calls: {:?}",
        sim.calls()
    );
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn large_upload_rejects_size_and_part_count_before_network() {
    struct Virtual(u64);
    impl b2_sdk::files::upload::UploadBody for Virtual {
        fn len(&self) -> Option<u64> {
            Some(self.0)
        }
        fn replayable(&self) -> bool {
            true
        }
        fn checksum(&self) -> Option<b2_sdk::types::Sha1Digest> {
            Some(b2_sdk::types::Sha1Digest([0; 20]))
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            panic!("invalid sizes must be rejected before opening")
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("large-limits-test");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    for length in [50_000_000_001, 10_000_000_000_001] {
        let before = sim.calls();
        let error = client
            .files()
            .upload(&bucket, "large", Virtual(length), UploadOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
        if length == 50_000_000_001 {
            assert!(
                error.to_string().contains("5000001"),
                "error should name the minimum part size needed: {error}"
            );
        }
        assert_eq!(sim.calls(), before);
    }
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn unknown_stream_preserves_caller_supplied_sha1() {
    struct KnownChecksum(Bytes, b2_sdk::types::Sha1Digest);
    impl b2_sdk::files::upload::UploadBody for KnownChecksum {
        fn len(&self) -> Option<u64> {
            None
        }
        fn replayable(&self) -> bool {
            false
        }
        fn checksum(&self) -> Option<b2_sdk::types::Sha1Digest> {
            Some(self.1)
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            let bytes = self.0.clone();
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
            })
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("known-hash-stream");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let bytes = Bytes::from(vec![4; 5_000_001]);
    let digest = b2_sdk::types::Sha1Digest(<sha1::Sha1 as sha1::Digest>::digest(&bytes).into());
    let version = client
        .files()
        .upload(
            &bucket,
            "stream",
            KnownChecksum(bytes.clone(), digest),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        version.file_info.get("large_file_sha1"),
        Some(&digest.to_string())
    );
    let before = sim.calls();
    let incorrect = b2_sdk::types::Sha1Digest([0; 20]);
    let error = client
        .files()
        .upload(
            &bucket,
            "stream-bad",
            KnownChecksum(bytes, incorrect),
            UploadOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert_eq!(
        sim.calls().get("b2_finish_large_file"),
        before.get("b2_finish_large_file")
    );
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
}

#[cfg(feature = "simulator")]
#[derive(Debug)]
struct CaptureLargeStart {
    transport: SmallPartSimulator,
    starts: Mutex<Vec<serde_json::Value>>,
}
#[cfg(feature = "simulator")]
impl HttpTransport for CaptureLargeStart {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        if request.uri().path().ends_with("b2_start_large_file") {
            self.starts
                .lock()
                .unwrap()
                .push(serde_json::from_slice(request.body()).unwrap());
        }
        self.transport.execute(request)
    }
    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        self.transport.execute_upload(request)
    }
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn large_start_preserves_json_name_and_metadata_without_percent_encoding() {
    let sim = b2_sdk::transport::Simulator::new();
    let mock = Arc::new(CaptureLargeStart {
        transport: SmallPartSimulator(sim),
        starts: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(mock.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let bucket = client
        .buckets()
        .create(
            "json-encoding-test",
            b2_sdk::buckets::BucketCreate {
                file_lock_enabled: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .bucket
        .bucket_id;
    let name = "dir/a % 雪";
    let result = client
        .files()
        .upload(
            &bucket,
            name,
            Bytes::from(vec![5; 5_000_001]),
            UploadOptions::default()
                .with_file_info("label / 雪", "a % b")
                .with_legal_hold(b2_sdk::types::LegalHold::On)
                .with_retention(b2_sdk::files::retention::FileRetention::new(
                    b2_sdk::types::RetentionMode::Governance,
                    std::time::UNIX_EPOCH + std::time::Duration::from_secs(2_000_000_000),
                )),
        )
        .await
        .unwrap();
    assert_eq!(result.file_name, name);
    assert!(
        matches!(result.retention_state().unwrap(), Some(b2_sdk::files::retention::FileRetentionState::Set(value)) if value.mode == b2_sdk::types::RetentionMode::Governance)
    );
    assert_eq!(
        result.legal_hold_state().unwrap(),
        Some(b2_sdk::files::legal_hold::LegalHoldState::Known(
            b2_sdk::types::LegalHold::On
        ))
    );
    let starts = mock.starts.lock().unwrap();
    assert_eq!(starts[0]["fileName"], name);
    assert_eq!(starts[0]["fileInfo"]["label / 雪"], "a % b");
    assert_eq!(starts[0]["legalHold"], "on");
    assert_eq!(starts[0]["fileRetention"]["mode"], "governance");
    assert_eq!(
        starts[0]["fileRetention"]["retainUntilTimestamp"],
        2_000_000_000_000i64
    );
}

#[tokio::test]
async fn upload_uses_the_configured_client_user_agent() {
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(mock.clone())
            .with_user_agent_suffix("upload-agent-test"),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    client
        .files()
        .upload(&bucket, "file", Bytes::new(), UploadOptions::default())
        .await
        .unwrap();
    let uploads = mock.uploads.lock().unwrap();
    assert!(
        uploads[0]
            .1
            .get("user-agent")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("upload-agent-test")
    );
}

#[tokio::test]
async fn upload_object_lock_uses_reduced_metadata_limit_and_headers() {
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let options = UploadOptions::default().with_legal_hold(b2_sdk::types::LegalHold::On);
    client
        .files()
        .upload(&bucket, "x", Bytes::new(), options.clone())
        .await
        .unwrap();
    assert_eq!(
        mock.uploads.lock().unwrap()[0].1["x-bz-file-legal-hold"],
        "on"
    );
    let before = mock.api.lock().unwrap().len();
    let attempts = *mock.upload_attempts.lock().unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "x",
            Bytes::new(),
            options.with_file_info("a", "x".repeat(2049)),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert_eq!(mock.api.lock().unwrap().len(), before);
    assert_eq!(*mock.upload_attempts.lock().unwrap(), attempts);
}

#[tokio::test]
async fn upload_retention_sends_paired_headers_and_rejects_unknown_mode() {
    use b2_sdk::files::retention::FileRetention;
    use b2_sdk::types::RetentionMode;
    use std::time::{Duration, UNIX_EPOCH};
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let setting = FileRetention::new(
        RetentionMode::Governance,
        UNIX_EPOCH + Duration::from_secs(2_000_000_000),
    );
    client
        .files()
        .upload(
            &bucket,
            "file",
            Bytes::new(),
            UploadOptions::default().with_retention(setting),
        )
        .await
        .unwrap();
    {
        let uploads = mock.uploads.lock().unwrap();
        assert_eq!(uploads[0].1["x-bz-file-retention-mode"], "governance");
        assert_eq!(
            uploads[0].1["x-bz-file-retention-retain-until-timestamp"],
            "2000000000000"
        );
    }
    let before = mock.api.lock().unwrap().len();
    let invalid = FileRetention::new(
        RetentionMode::Unknown("later".into()),
        UNIX_EPOCH + Duration::from_secs(2_000_000_000),
    );
    let error = client
        .files()
        .upload(
            &bucket,
            "file",
            Bytes::new(),
            UploadOptions::default().with_retention(invalid),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert_eq!(mock.api.lock().unwrap().len(), before);
}

#[tokio::test]
async fn upload_error_preserves_safe_b2_code_and_request_id() {
    let mock = Arc::new(UploadMock::default());
    mock.responses
        .lock()
        .unwrap()
        .push_back((403, "access denied".into(), None));
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let error = client
        .files()
        .upload(&bucket, "file", Bytes::new(), UploadOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(403));
    assert_eq!(error.b2_code(), Some("bad_request"));
    assert_eq!(error.request_id(), Some("req-123"));
}

#[tokio::test]
async fn upload_redacts_secrets_echoed_in_error_code_and_request_id() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let encoded_key = STANDARD.encode([42u8; 32]);
    for (echo, key) in [
        ("upload-token-canary".to_owned(), false),
        (encoded_key.clone(), true),
        ("*".repeat(32), true),
    ] {
        let mock = Arc::new(UploadMock::default());
        *mock.diagnostic_echo.lock().unwrap() = Some(echo.clone());
        mock.responses
            .lock()
            .unwrap()
            .push_back((403, echo.clone(), None));
        let client = Client::new("id", "secret", ClientOptions::new().with_transport(mock))
            .await
            .unwrap();
        let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
        let options = if key {
            UploadOptions::default()
                .with_customer_key(b2_sdk::encryption::SseCustomerKey::new([42; 32]))
        } else {
            UploadOptions::default()
        };
        let error = client
            .files()
            .upload(&bucket, "file", Bytes::new(), options)
            .await
            .unwrap_err();
        assert!(!format!("{error:?} {error}").contains(&echo));
        assert_eq!(error.b2_code(), None);
        assert_eq!(error.request_id(), None);
    }
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn large_start_retry_exhaustion_preserves_safe_b2_code() {
    let failures = (1..=5)
        .map(|nth| {
            b2_sdk::transport::ScriptedFailure::new(
                "b2_start_large_file",
                nth,
                503,
                "service_unavailable",
                "try again",
            )
        })
        .collect();
    let sim = b2_sdk::transport::Simulator::new().with_failures(failures);
    let bucket = sim.seed("large-start-error");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "large",
            Bytes::from(vec![7; 5_000_001]),
            UploadOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(503));
    assert_eq!(error.b2_code(), Some("service_unavailable"));
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&5));
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn large_start_retry_exhaustion_redacts_echoed_customer_key() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let canary = STANDARD.encode([42u8; 32]);
    let failures = (1..=5)
        .map(|nth| {
            b2_sdk::transport::ScriptedFailure::new(
                "b2_start_large_file",
                nth,
                503,
                &canary,
                &canary,
            )
        })
        .collect();
    let sim = b2_sdk::transport::Simulator::new().with_failures(failures);
    let bucket = sim.seed("large-start-secret");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim)))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let options = UploadOptions::default()
        .with_customer_key(b2_sdk::encryption::SseCustomerKey::new([42; 32]));
    let error = client
        .files()
        .upload(&bucket, "large", Bytes::from(vec![7; 5_000_001]), options)
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(503));
    assert_eq!(error.b2_code(), None);
    assert!(!format!("{error:?} {error}").contains(&canary));
}

#[tokio::test]
async fn upload_sha1_hyphenated_mismatch_is_classified() {
    let mock = Arc::new(UploadMock::default());
    mock.responses
        .lock()
        .unwrap()
        .push_back((400, "SHA-1 mismatch".into(), None));
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let error = client
        .files()
        .upload(&bucket, "file", Bytes::new(), UploadOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert_eq!(*mock.upload_attempts.lock().unwrap(), 1);
}

#[derive(Debug)]
struct EarlySuccess(UploadMock);
impl HttpTransport for EarlySuccess {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        self.0.execute(request)
    }
    fn execute_upload(
        &self,
        _request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async {
            Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                "fixtures/v4/upload_file.json"
            ))))
        })
    }
}
#[tokio::test]
async fn upload_does_not_accept_success_before_body_is_read() {
    let mock = Arc::new(EarlySuccess(UploadMock::default()));
    let client = Client::new("id", "secret", ClientOptions::new().with_transport(mock))
        .await
        .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let error = client
        .files()
        .upload(&bucket, "file", TwoChunkBody, UploadOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);

    let error = client
        .files()
        .upload(
            &bucket,
            "file",
            Bytes::from_static(b"abc"),
            UploadOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert!(error.to_string().contains("before the body was consumed"));
}

#[cfg(feature = "simulator")]
#[derive(Debug)]
struct EarlyPart(SmallPartSimulator);
#[cfg(feature = "simulator")]
impl HttpTransport for EarlyPart {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        self.0.execute(request)
    }
    fn execute_upload(
        &self,
        _request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async { Ok(Response::new(Bytes::from_static(b"{}"))) })
    }
}
#[cfg(feature = "simulator")]
#[tokio::test]
async fn multipart_does_not_accept_success_before_part_is_read() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("early-part");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(EarlyPart(SmallPartSimulator(sim.clone()))))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "large",
            Bytes::from(vec![7; 5_000_001]),
            UploadOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn unknown_stream_rejects_unverified_reserved_sha1_metadata() {
    struct Unknown(Bytes);
    impl b2_sdk::files::upload::UploadBody for Unknown {
        fn len(&self) -> Option<u64> {
            None
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            let bytes = self.0.clone();
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
            })
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("unverified-sha1");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let before = sim.calls();
    let error = client
        .files()
        .upload(
            &bucket,
            "stream",
            Unknown(Bytes::from(vec![7; 5_000_001])),
            UploadOptions::default().with_file_info(
                "large_file_sha1",
                "0000000000000000000000000000000000000000",
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert_eq!(sim.calls(), before);
}

#[test]
fn upload_plan_names_existing_boundary_tests() {
    let plan = include_str!("../docs/exec-plans/active/files-upload/plan.md");
    let source = include_str!("files_upload.rs");
    for name in [
        "unknown_length_stream_dispatches_single_and_multipart_at_threshold",
        "upload_429_waits_and_reuses_the_same_url",
        "upload_exhausts_five_urls_without_reauthorize",
        "upload_token_conflict_renews_and_checksum_error_does_not",
        "upload_outcome_unknown_renews_url",
        "upload_body_read_error_surfaces_cause_without_retry",
    ] {
        assert!(
            plan.contains(&format!("`{name}`")),
            "plan does not name {name}"
        );
        assert!(
            source.contains(&format!("async fn {name}(")),
            "test {name} is absent"
        );
    }
}

#[test]
fn upload_spec_and_api_docs_describe_unknown_stream_delegation() {
    let spec = include_str!("../docs/product-specs/features/files-upload/spec.md");
    let source = include_str!("../src/files/upload.rs");
    assert!(spec.contains("unknown-length sources delegate"));
    assert!(!spec.contains("no unknown-length slabbing"));
    assert!(source.contains("bounded buffering for sources with unknown length"));
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn upload_known_length_threshold_boundary() {
    for (size, large) in [(5_000_000, false), (5_000_001, true)] {
        let sim = b2_sdk::transport::Simulator::new();
        let bucket = sim.seed("known-threshold-test");
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new()
                .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        let result = client
            .files()
            .upload(
                &bucket,
                "file",
                Bytes::from(vec![42; size]),
                UploadOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(result.content_length, size as u64);
        assert_eq!(sim.calls().contains_key("b2_start_large_file"), large);
        assert_eq!(sim.calls().contains_key("b2_upload_file"), !large);
    }
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn unknown_stream_accepts_whole_checksum_in_upload_options() {
    struct Unknown(Bytes);
    impl b2_sdk::files::upload::UploadBody for Unknown {
        fn len(&self) -> Option<u64> {
            None
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            let bytes = self.0.clone();
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
            })
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("checksum-options");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let bytes = Bytes::from(vec![4; 5_000_001]);
    let digest = b2_sdk::types::Sha1Digest(<sha1::Sha1 as sha1::Digest>::digest(&bytes).into());
    let version = client
        .files()
        .upload(
            &bucket,
            "stream",
            Unknown(bytes.clone()),
            UploadOptions::default().with_whole_file_sha1(digest),
        )
        .await
        .unwrap();
    assert_eq!(
        version.file_info.get("large_file_sha1"),
        Some(&digest.to_string())
    );
    let bad = b2_sdk::types::Sha1Digest([0; 20]);
    let error = client
        .files()
        .upload(
            &bucket,
            "bad",
            Unknown(bytes),
            UploadOptions::default().with_whole_file_sha1(bad),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
}

#[tokio::test]
async fn upload_option_checksum_mismatch_is_not_retried() {
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "file",
            TwoChunkBody,
            UploadOptions::default().with_whole_file_sha1(b2_sdk::types::Sha1Digest([0; 20])),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert_eq!(*mock.upload_attempts.lock().unwrap(), 1);
}

#[tokio::test(start_paused = true)]
async fn upload_429_attempts_are_capped_at_twenty_on_one_url() {
    let mock = Arc::new(UploadMock::default());
    for _ in 0..21 {
        mock.responses
            .lock()
            .unwrap()
            .push_back((429, "slow down".into(), Some("1".into())));
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let error = client
        .files()
        .upload(&bucket, "file", Bytes::new(), UploadOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(429));
    assert_eq!(*mock.upload_attempts.lock().unwrap(), 20);
    assert_eq!(mock.api.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn malformed_sha1_header_is_api_error_not_checksum_mismatch() {
    let mock = Arc::new(UploadMock::default());
    mock.responses.lock().unwrap().push_back((
        400,
        "invalid X-Bz-Content-Sha1 format".into(),
        None,
    ));
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let error = client
        .files()
        .upload(&bucket, "file", Bytes::new(), UploadOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Api);
    assert_eq!(error.status(), Some(400));
    assert_eq!(error.b2_code(), Some("bad_request"));
    assert_eq!(*mock.upload_attempts.lock().unwrap(), 1);
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn start_large_sha1_mention_remains_api_error() {
    let sim = b2_sdk::transport::Simulator::new().with_failures(vec![
        b2_sdk::transport::ScriptedFailure::new(
            "b2_start_large_file",
            1,
            400,
            "bad_request",
            "Sha1 did not match data received",
        ),
    ]);
    let bucket = sim.seed("start-sha-error");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "file",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Api);
    assert_eq!(error.status(), Some(400));
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn known_nonreplayable_large_source_uploads_without_inventing_checksum() {
    struct Once(Bytes, std::sync::atomic::AtomicUsize);
    impl b2_sdk::files::upload::UploadBody for Once {
        fn len(&self) -> Option<u64> {
            Some(self.0.len() as u64)
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            assert_eq!(
                self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
                0,
                "source must be opened once"
            );
            let bytes = self.0.clone();
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
            })
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("nonreplayable-large");
    let capture = Arc::new(CaptureLargeStart {
        transport: SmallPartSimulator(sim.clone()),
        starts: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(capture.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let source = Once(
        Bytes::from(vec![1; 5_000_001]),
        std::sync::atomic::AtomicUsize::new(0),
    );
    let result = client
        .files()
        .upload(&bucket, "file", source, UploadOptions::default())
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
    assert!(!result.file_info.contains_key("large_file_sha1"));
    assert!(
        capture.starts.lock().unwrap()[0]["fileInfo"]
            .get("large_file_sha1")
            .is_none()
    );
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::files::upload::UploadVerification::Unavailable
    );
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&2));
}

#[test]
fn upload_docs_explain_multipart_checksum_info_slot() {
    let source = include_str!("../src/files/upload.rs");
    let docs = source
        .split("pub fn with_file_info(")
        .next()
        .unwrap()
        .rsplit("    /// Add one custom file-information entry.")
        .next()
        .unwrap();
    assert!(docs.contains("at most nine custom entries"));
    assert!(docs.contains("`large_file_sha1`"));
}

#[test]
fn single_pass_multipart_docs_explain_retry_and_memory_contract() {
    let source = include_str!("../src/files/upload.rs");
    let body_docs = source
        .split("pub trait UploadBody")
        .next()
        .unwrap()
        .rsplit("/// A source that can open")
        .next()
        .unwrap();
    let upload_docs = source
        .split("pub async fn upload<B: UploadBody>")
        .next()
        .unwrap()
        .rsplit("    /// Upload a body as one file version")
        .next()
        .unwrap();
    for docs in [body_docs, upload_docs] {
        assert!(docs.contains("single-pass multipart"));
        assert!(docs.contains("retry buffered parts"));
        assert!(docs.contains("without reopening"));
        assert!(docs.contains("whole-file SHA-1"));
    }
    let spec = include_str!("../docs/product-specs/features/large-multipart/spec.md");
    assert!(spec.contains("configured in-flight concurrency"));
    assert!(!spec.contains("Peak memory for this sequential capability is one part"));
    assert!(!spec.contains("No parallel uploads"));
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn replayable_multipart_hashes_before_start_and_reports_verified() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Replayable(Bytes, Arc<AtomicUsize>);
    impl b2_sdk::files::upload::UploadBody for Replayable {
        fn len(&self) -> Option<u64> {
            Some(self.0.len() as u64)
        }
        fn replayable(&self) -> bool {
            true
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            self.1.fetch_add(1, Ordering::SeqCst);
            let bytes = self.0.clone();
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
            })
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("d7-replayable");
    let capture = Arc::new(CaptureLargeStart {
        transport: SmallPartSimulator(sim.clone()),
        starts: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(capture.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let bytes = Bytes::from(vec![17; 5_000_001]);
    let expected =
        b2_sdk::types::Sha1Digest::from_hex("2737f38f1bfbf27a05d37aacb499d5d2fbbd501a").unwrap();
    let opens = Arc::new(AtomicUsize::new(0));
    let result = client
        .files()
        .upload(
            &bucket,
            "replayable",
            Replayable(bytes, opens.clone()),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(opens.load(Ordering::SeqCst), 2);
    assert_eq!(
        capture.starts.lock().unwrap()[0]["fileInfo"]["large_file_sha1"],
        expected.to_string()
    );
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::files::upload::UploadVerification::Verified
    );
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn supplied_single_pass_checksum_is_sent_and_verified_without_reopening() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Once(Bytes, Arc<AtomicUsize>);
    impl b2_sdk::files::upload::UploadBody for Once {
        fn len(&self) -> Option<u64> {
            Some(self.0.len() as u64)
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            assert_eq!(self.1.fetch_add(1, Ordering::SeqCst), 0);
            let bytes = self.0.clone();
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
            })
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("d7-supplied");
    let capture = Arc::new(CaptureLargeStart {
        transport: SmallPartSimulator(sim.clone()),
        starts: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(capture.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let bytes = Bytes::from(vec![23; 5_000_001]);
    let expected =
        b2_sdk::types::Sha1Digest::from_hex("e54bfd5abbbbbaa8e16fc4313d7078b1b31fcf69").unwrap();
    let opens = Arc::new(AtomicUsize::new(0));
    let result = client
        .files()
        .upload(
            &bucket,
            "supplied",
            Once(bytes, opens.clone()),
            UploadOptions::default().with_whole_file_sha1(expected),
        )
        .await
        .unwrap();
    assert_eq!(opens.load(Ordering::SeqCst), 1);
    assert_eq!(
        capture.starts.lock().unwrap()[0]["fileInfo"]["large_file_sha1"],
        expected.to_string()
    );
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::files::upload::UploadVerification::Verified
    );
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&2));
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn incorrect_known_digest_fails_before_start() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("d7-bad-digest");
    let capture = Arc::new(CaptureLargeStart {
        transport: SmallPartSimulator(sim.clone()),
        starts: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(capture.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "bad",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default().with_whole_file_sha1(b2_sdk::types::Sha1Digest([0; 20])),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert!(capture.starts.lock().unwrap().is_empty());
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn single_pass_failure_mid_parts_does_not_finish() {
    struct Broken;
    impl b2_sdk::files::upload::UploadBody for Broken {
        fn len(&self) -> Option<u64> {
            Some(5_000_001)
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::iter(vec![
                    Ok(Bytes::from(vec![9; 5_000_000])),
                    Err(std::io::Error::other("source failed mid-upload")),
                ])) as RequestBody)
            })
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("d7-broken");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "broken",
            Broken,
            UploadOptions::default().with_concurrency(1),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert!(!error.to_string().contains("unfinished file ID"));
    assert!(!error.to_string().contains("cleanup failed"));
    let cause = std::error::Error::source(&error).expect("original source error retained");
    assert!(cause.to_string().contains("source failed mid-upload"));
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn single_pass_multipart_metadata_slots_depend_on_digest() {
    struct Once(Bytes);
    impl b2_sdk::files::upload::UploadBody for Once {
        fn len(&self) -> Option<u64> {
            Some(self.0.len() as u64)
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            let bytes = self.0.clone();
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
            })
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("d7-slots");
    let capture = Arc::new(CaptureLargeStart {
        transport: SmallPartSimulator(sim.clone()),
        starts: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(capture.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let mut options = UploadOptions::default();
    for i in 0..10 {
        options = options.with_file_info(format!("key{i}"), "value");
    }
    let result = client
        .files()
        .upload(
            &bucket,
            "ten-fields",
            Once(Bytes::from(vec![1; 5_000_001])),
            options.clone(),
        )
        .await
        .unwrap();
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::files::upload::UploadVerification::Unavailable
    );
    assert_eq!(
        capture.starts.lock().unwrap()[0]["fileInfo"]
            .as_object()
            .unwrap()
            .len(),
        10
    );
    let before = capture.starts.lock().unwrap().len();
    let digest =
        b2_sdk::types::Sha1Digest::from_hex("226499fa5550aa7c8bdc9bf23d3019cf42d80ed6").unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "eleven-fields",
            Once(Bytes::from(vec![1; 5_000_001])),
            options.with_whole_file_sha1(digest),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(
        error
            .to_string()
            .contains("large upload needs one file information slot for SHA-1")
    );
    assert_eq!(capture.starts.lock().unwrap().len(), before);

    let mut nine = UploadOptions::default().with_whole_file_sha1(digest);
    for i in 0..9 {
        nine = nine.with_file_info(format!("key{i}"), "value");
    }
    let result = client
        .files()
        .upload(
            &bucket,
            "nine-plus-digest",
            Once(Bytes::from(vec![1; 5_000_001])),
            nine,
        )
        .await
        .unwrap();
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::UploadVerification::Verified
    );
    let starts = capture.starts.lock().unwrap();
    let info = starts.last().unwrap()["fileInfo"].as_object().unwrap();
    assert_eq!(info.len(), 10);
    assert_eq!(info["large_file_sha1"], digest.to_string());
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn wrong_single_pass_supplied_digest_cancels_without_finishing() {
    struct Once(Bytes);
    impl b2_sdk::files::upload::UploadBody for Once {
        fn len(&self) -> Option<u64> {
            Some(self.0.len() as u64)
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            let bytes = self.0.clone();
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
            })
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("d7-wrong-supplied");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "bad",
            Once(Bytes::from(vec![1; 5_000_001])),
            UploadOptions::default().with_whole_file_sha1(b2_sdk::types::Sha1Digest([0; 20])),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn wrong_small_checksum_never_stores_a_version_in_header_or_trailer_mode() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug)]
    struct CountUploads {
        sim: b2_sdk::transport::Simulator,
        attempts: Arc<AtomicUsize>,
    }
    impl HttpTransport for CountUploads {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.sim.execute(request)
        }
        fn execute_upload(
            &self,
            request: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            self.sim.execute_upload(request)
        }
    }
    struct Small {
        known: bool,
    }
    impl b2_sdk::files::upload::UploadBody for Small {
        fn len(&self) -> Option<u64> {
            Some(3)
        }
        fn replayable(&self) -> bool {
            true
        }
        fn checksum(&self) -> Option<b2_sdk::types::Sha1Digest> {
            self.known.then_some(b2_sdk::types::Sha1Digest([0; 20]))
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            Box::pin(async {
                Ok(Box::pin(futures_util::stream::once(async {
                    Ok(Bytes::from_static(b"abc"))
                })) as RequestBody)
            })
        }
    }
    for known in [false, true] {
        let sim = b2_sdk::transport::Simulator::new();
        let bucket = sim.seed(if known { "bad-header" } else { "bad-trailer" });
        let attempts = Arc::new(AtomicUsize::new(0));
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new()
                .with_transport(Arc::new(CountUploads {
                    sim: sim.clone(),
                    attempts: attempts.clone(),
                }))
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        let result = client
            .files()
            .upload(
                &bucket,
                "bad",
                Small { known },
                UploadOptions::default().with_whole_file_sha1(b2_sdk::types::Sha1Digest([0; 20])),
            )
            .await;
        assert!(
            matches!(result, Err(ref error) if error.kind() == b2_sdk::ErrorKind::ChecksumMismatch),
            "known={known}: {result:?}"
        );
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            1,
            "digest failure must not retry"
        );
        let entries: Vec<_> = client
            .files()
            .list_versions(&bucket, b2_sdk::files::ListOptions::default())
            .unwrap()
            .collect()
            .await;
        assert!(entries.is_empty(), "known={known}: {entries:?}");
    }
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn single_pass_multipart_retries_buffered_part_without_reopening() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Once(Bytes, Arc<AtomicUsize>);
    impl b2_sdk::UploadBody for Once {
        fn len(&self) -> Option<u64> {
            Some(self.0.len() as u64)
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            assert_eq!(self.1.fetch_add(1, Ordering::SeqCst), 0);
            let bytes = self.0.clone();
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
            })
        }
    }
    let sim = b2_sdk::transport::Simulator::new().with_failures(vec![
        b2_sdk::transport::ScriptedFailure::new(
            "b2_upload_part",
            1,
            503,
            "service_unavailable",
            "retry part",
        ),
    ]);
    let bucket = sim.seed("single-pass-part-retry");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let opens = Arc::new(AtomicUsize::new(0));
    let result = client
        .files()
        .upload(
            &bucket,
            "retry",
            Once(Bytes::from(vec![1; 5_000_001]), opens.clone()),
            UploadOptions::default().with_concurrency(1),
        )
        .await
        .unwrap();
    assert_eq!(opens.load(Ordering::SeqCst), 1);
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::UploadVerification::Unavailable
    );
    assert!(!result.file_info.contains_key("large_file_sha1"));
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&3));
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_retry_does_not_double_hash_a_part() {
    let sim = b2_sdk::transport::Simulator::new().with_failures(vec![
        b2_sdk::transport::ScriptedFailure::new(
            "b2_upload_part",
            1,
            503,
            "service_unavailable",
            "retry part",
        ),
    ]);
    let bucket = sim.seed("retry-digest");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let digest =
        b2_sdk::types::Sha1Digest::from_hex("226499fa5550aa7c8bdc9bf23d3019cf42d80ed6").unwrap();
    let file = client
        .files()
        .upload(
            &bucket,
            "retry",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default().with_whole_file_sha1(digest),
        )
        .await
        .unwrap();
    assert_eq!(
        file.whole_file_verification(),
        b2_sdk::files::upload::UploadVerification::Verified
    );
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&3));
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn unknown_length_replayable_multipart_hashes_before_start() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Replayable(Bytes, Arc<AtomicUsize>);
    impl b2_sdk::files::upload::UploadBody for Replayable {
        fn len(&self) -> Option<u64> {
            None
        }
        fn replayable(&self) -> bool {
            true
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            self.1.fetch_add(1, Ordering::SeqCst);
            let bytes = self.0.clone();
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
            })
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("d7-unknown-replay");
    let capture = Arc::new(CaptureLargeStart {
        transport: SmallPartSimulator(sim.clone()),
        starts: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(capture.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let opens = Arc::new(AtomicUsize::new(0));
    let file = client
        .files()
        .upload(
            &bucket,
            "unknown-replay",
            Replayable(Bytes::from(vec![17; 5_000_001]), opens.clone()),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(opens.load(Ordering::SeqCst), 2);
    assert_eq!(
        capture.starts.lock().unwrap()[0]["fileInfo"]["large_file_sha1"],
        "2737f38f1bfbf27a05d37aacb499d5d2fbbd501a"
    );
    assert_eq!(
        file.whole_file_verification(),
        b2_sdk::files::upload::UploadVerification::Verified
    );
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[cfg(feature = "simulator")]
#[test]
fn dropping_multipart_future_outside_runtime_cancels_started_upload() {
    #[derive(Debug)]
    struct StalledPart {
        inner: SmallPartSimulator,
        started: Arc<tokio::sync::Notify>,
        parts: std::sync::atomic::AtomicUsize,
        started_id: Arc<Mutex<Option<String>>>,
        cancelled: Arc<Mutex<Vec<String>>>,
    }
    impl HttpTransport for StalledPart {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let is_start = request.uri().path().ends_with("b2_start_large_file");
            if request.uri().path().ends_with("b2_cancel_large_file") {
                let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap();
                self.cancelled
                    .lock()
                    .unwrap()
                    .push(body["fileId"].as_str().unwrap().to_owned());
            }
            Box::pin(async move {
                let response = self.inner.execute(request).await?;
                if is_start {
                    let body: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
                    *self.started_id.lock().unwrap() =
                        Some(body["fileId"].as_str().unwrap().to_owned());
                }
                Ok(response)
            })
        }
        fn execute_upload(
            &self,
            request: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            if request.uri().path().starts_with("/upload/part/")
                && self.parts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1
            {
                self.started.notify_one();
                Box::pin(std::future::pending())
            } else {
                self.inner.execute_upload(request)
            }
        }
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("outside-runtime-drop");
    let started = Arc::new(tokio::sync::Notify::new());
    let started_id = Arc::new(Mutex::new(None));
    let cancelled = Arc::new(Mutex::new(Vec::new()));
    let client = runtime
        .block_on(Client::new(
            "id",
            "secret",
            ClientOptions::new()
                .with_transport(Arc::new(StalledPart {
                    inner: SmallPartSimulator(sim.clone()),
                    started: started.clone(),
                    parts: std::sync::atomic::AtomicUsize::new(0),
                    started_id: started_id.clone(),
                    cancelled: cancelled.clone(),
                }))
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host(),
        ))
        .unwrap();
    let mut upload = Box::pin(async move {
        client
            .files()
            .upload(
                &bucket,
                "pending",
                Bytes::from(vec![1; 5_000_001]),
                UploadOptions::default().with_concurrency(1),
            )
            .await
    });
    runtime.block_on(async {
        tokio::select! {
            _ = started.notified() => {},
            result = &mut upload => panic!("upload unexpectedly finished: {result:?}"),
        }
    });
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&1));
    drop(upload);
    runtime.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while sim.calls().get("b2_cancel_large_file") != Some(&1) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("dropping the future outside the runtime must schedule cancellation");
    });
    assert_eq!(
        *cancelled.lock().unwrap(),
        vec![started_id.lock().unwrap().clone().unwrap()]
    );
}

#[tokio::test]
async fn known_checksum_sources_must_end_at_declared_length_before_success() {
    struct Extra {
        declared: usize,
    }
    impl b2_sdk::files::upload::UploadBody for Extra {
        fn len(&self) -> Option<u64> {
            Some(self.declared as u64)
        }
        fn replayable(&self) -> bool {
            false
        }
        fn checksum(&self) -> Option<b2_sdk::types::Sha1Digest> {
            Some(
                b2_sdk::types::Sha1Digest::from_hex(if self.declared == 0 {
                    "da39a3ee5e6b4b0d3255bfef95601890afd80709"
                } else {
                    "a9993e364706816aba3e25717850c26c9cd0d89d"
                })
                .unwrap(),
            )
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            let first = if self.declared == 0 {
                Bytes::new()
            } else {
                Bytes::from_static(b"abc")
            };
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::iter(vec![
                    Ok(first),
                    Ok(Bytes::from_static(b"extra")),
                ])) as RequestBody)
            })
        }
    }
    #[derive(Debug, Default)]
    struct Cutoff {
        base: UploadMock,
    }
    impl HttpTransport for Cutoff {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.base.execute(request)
        }
        fn execute_upload(
            &self,
            request: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async move {
                let (parts, mut body) = request.into_parts();
                let expected: usize = parts.headers["content-length"]
                    .to_str()
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut received = 0;
                while received < expected {
                    let chunk = body
                        .next()
                        .await
                        .ok_or_else(|| TransportError::new("short body"))?
                        .map_err(|e| TransportError::new(e.to_string()))?;
                    received += chunk.len();
                }
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "fixtures/v4/upload_file.json"
                ))))
            })
        }
    }
    for declared in [0, 3] {
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(Arc::new(Cutoff::default())),
        )
        .await
        .unwrap();
        let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
        let error = client
            .files()
            .upload(
                &bucket,
                "extra",
                Extra { declared },
                UploadOptions::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.kind(),
            b2_sdk::ErrorKind::StreamIo,
            "declared {declared}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn missing_upload_streaming_support_fails_without_retry() {
    #[derive(Debug, Default)]
    struct BufferedOnly(UploadMock);
    impl HttpTransport for BufferedOnly {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.0.execute(request)
        }
    }
    let mock = Arc::new(BufferedOnly::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "no-streaming",
            Bytes::from_static(b"abc"),
            UploadOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(!error.is_retryable());
    assert_eq!(mock.0.api.lock().unwrap().len(), 1);
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn multipart_part_size_rejects_out_of_range_before_requests() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("part-size-bounds");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    for size in [0, 4_999_999, 5_000_000_001] {
        let before = sim.calls();
        let error = client
            .files()
            .upload(
                &bucket,
                "invalid",
                Bytes::new(),
                UploadOptions::default().with_part_size(size),
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.kind(),
            b2_sdk::ErrorKind::InvalidConfig,
            "size {size}"
        );
        assert_eq!(sim.calls(), before, "size {size} must fail before requests");
    }
    for size in [5_000_000, 5_000_000_000] {
        client
            .files()
            .upload(
                &bucket,
                "valid",
                Bytes::new(),
                UploadOptions::default().with_part_size(size),
            )
            .await
            .unwrap();
    }
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn configured_part_size_controls_threshold_and_parts() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("configured-part-size");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let options = UploadOptions::default().with_part_size(5_000_000);
    client
        .files()
        .upload(
            &bucket,
            "threshold",
            Bytes::from(vec![1; 5_000_000]),
            options.clone(),
        )
        .await
        .unwrap();
    assert_eq!(sim.calls().get("b2_upload_file"), Some(&1));
    client
        .files()
        .upload(&bucket, "larger", Bytes::from(vec![1; 5_000_001]), options)
        .await
        .unwrap();
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&2));
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn multipart_part_headers_and_finish_hashes_match_ordered_bytes() {
    #[derive(Debug)]
    struct Inspect {
        inner: SmallPartSimulator,
        parts: Mutex<Vec<(String, String, String)>>,
        finishes: Mutex<Vec<serde_json::Value>>,
    }
    impl HttpTransport for Inspect {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            if request.uri().path().ends_with("b2_finish_large_file") {
                self.finishes
                    .lock()
                    .unwrap()
                    .push(serde_json::from_slice(request.body()).unwrap());
            }
            self.inner.execute(request)
        }
        fn execute_upload(
            &self,
            request: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let h = request.headers();
            self.parts.lock().unwrap().push((
                h["x-bz-part-number"].to_str().unwrap().to_owned(),
                h["content-length"].to_str().unwrap().to_owned(),
                h["x-bz-content-sha1"].to_str().unwrap().to_owned(),
            ));
            self.inner.execute_upload(request)
        }
    }
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("parts-wire");
    let capture = Arc::new(Inspect {
        inner: SmallPartSimulator(sim),
        parts: Mutex::new(Vec::new()),
        finishes: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(capture.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let mut data = vec![1; 5_000_000];
    data.push(2);
    client
        .files()
        .upload(
            &bucket,
            "parts",
            Bytes::from(data),
            UploadOptions::default().with_concurrency(1),
        )
        .await
        .unwrap();
    let first = "3156039fd71e182ec1edcddda5c0071339cc4d5e";
    let second = "c4ea21bb365bbeeaf5f2c654883e56d11e43c44e";
    assert_eq!(
        *capture.parts.lock().unwrap(),
        vec![
            ("1".into(), "5000000".into(), first.into()),
            ("2".into(), "1".into(), second.into())
        ]
    );
    assert_eq!(
        capture.finishes.lock().unwrap()[0]["partSha1Array"],
        serde_json::json!([first, second])
    );
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_part_sha1_mismatch_is_not_retried() {
    let sim = b2_sdk::transport::Simulator::new().with_failures(vec![
        b2_sdk::transport::ScriptedFailure::new(
            "b2_upload_part",
            1,
            400,
            "bad_request",
            "Sha1 did not match data received",
        ),
    ]);
    let bucket = sim.seed("part-sha-failure");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "bad-part",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default().with_concurrency(1),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_cancel_failure_preserves_original_part_error() {
    let mut failures = vec![b2_sdk::transport::ScriptedFailure::new(
        "b2_upload_part",
        1,
        403,
        "access_denied",
        "part rejected",
    )];
    for n in 1..=5 {
        failures.push(b2_sdk::transport::ScriptedFailure::new(
            "b2_cancel_large_file",
            n,
            503,
            "service_unavailable",
            "cancel unavailable",
        ));
    }
    let sim = b2_sdk::transport::Simulator::new().with_failures(failures);
    let bucket = sim.seed("cancel-error");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "failed",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(403));
    assert_eq!(error.b2_code(), Some("access_denied"));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    assert!(
        sim.calls()
            .get("b2_cancel_large_file")
            .copied()
            .unwrap_or(0)
            >= 1
    );
}

#[cfg(feature = "simulator")]
#[derive(Debug)]
enum FirstFinish {
    LoseResponse,
    // Exercise the verified contentSha1 branch separately from normal multipart metadata.
    VerifiedContentSha1,
    WrongLength,
    GatewayError(u16),
    LoseRequest,
    CompetingWriter,
}

#[cfg(feature = "simulator")]
#[derive(Debug)]
struct LostFinish {
    first: FirstFinish,
    inner: SmallPartSimulator,
    finishes: std::sync::atomic::AtomicUsize,
}
#[cfg(feature = "simulator")]
impl HttpTransport for LostFinish {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let lose = request.uri().path().ends_with("b2_finish_large_file")
            && self
                .finishes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                == 0;
        Box::pin(async move {
            if matches!(
                self.first,
                FirstFinish::VerifiedContentSha1 | FirstFinish::WrongLength
            ) && request.uri().path().ends_with("b2_get_file_info")
            {
                let response = self.inner.execute(request).await?;
                let (parts, body) = response.into_parts();
                let mut file: serde_json::Value = serde_json::from_slice(&body).unwrap();
                if matches!(self.first, FirstFinish::WrongLength) {
                    file["contentLength"] = 5_000_000.into();
                } else {
                    file["contentSha1"] = "226499fa5550aa7c8bdc9bf23d3019cf42d80ed6".into(); // 5,000,001 bytes of 0x01
                }
                return Ok(Response::from_parts(parts, Bytes::from(file.to_string())));
            }
            if !lose {
                return self.inner.execute(request).await;
            }
            match self.first {
                FirstFinish::LoseResponse
                | FirstFinish::VerifiedContentSha1
                | FirstFinish::WrongLength => {
                    self.inner.execute(request).await?;
                }
                FirstFinish::GatewayError(status) => {
                    assert!(self.inner.execute(request).await?.status().is_success());
                    return Ok(Response::builder()
                        .status(status)
                        .body(Bytes::from_static(
                            br#"{"code":"internal_error","message":"gateway error"}"#,
                        ))
                        .unwrap());
                }
                FirstFinish::LoseRequest => {}
                FirstFinish::CompetingWriter => {
                    let (headers, body) = request.into_parts();
                    let mut finish: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    let id = finish["fileId"].as_str().unwrap();
                    // B overwrites A's last part and commits its own ordered hash list.
                    let b_hash = "ae4f281df5a5d0ff3cad6371f76d5c29b6d953ec"; // SHA-1("B")
                    let part = Request::post(format!("/upload/part/{id}"))
                        .header("authorization", "simulator-part-token")
                        .header("x-bz-part-number", "2")
                        .header("x-bz-content-sha1", b_hash)
                        .header("content-length", "1")
                        .body(Bytes::from_static(b"B"))
                        .unwrap();
                    assert!(self.inner.execute(part).await?.status().is_success());
                    assert_ne!(finish["partSha1Array"][1], b_hash);
                    finish["partSha1Array"][1] = b_hash.into();
                    let competing = Request::from_parts(headers, Bytes::from(finish.to_string()));
                    assert!(self.inner.execute(competing).await?.status().is_success());
                }
            }

            Err(TransportError::outcome_unknown(
                "response lost after finish",
            ))
        })
    }
    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        self.inner.execute_upload(request)
    }
}

#[cfg(feature = "simulator")]
async fn lost_finish_client(sim: &b2_sdk::transport::Simulator, first: FirstFinish) -> Client {
    Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(LostFinish {
                inner: SmallPartSimulator(sim.clone()),
                first,
                finishes: 0.into(),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap()
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_reconciles_matching_service_verified_digest() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("finish-reconcile");
    let client = lost_finish_client(&sim, FirstFinish::VerifiedContentSha1).await;
    let result = client
        .files()
        .upload(
            &bucket,
            "finished",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::files::upload::UploadVerification::Verified
    );
    assert_eq!(result.file_name, "finished");
    assert_eq!(result.content_length, 5_000_001);
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&2));
    assert_eq!(sim.calls().get("b2_get_file_info"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_fresh_reconciles_with_start_digest_and_length() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("finish-reconcile-fresh");
    let client = lost_finish_client(&sim, FirstFinish::LoseResponse).await;
    let result = client
        .files()
        .upload(
            &bucket,
            "finished",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::files::upload::UploadVerification::Unavailable
    );
    assert_eq!(result.content_sha1, b2_sdk::types::ContentSha1::None);
    assert_eq!(result.content_length, 5_000_001);
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&2));
    assert_eq!(sim.calls().get("b2_get_file_info"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_fresh_competing_writer_verification_unavailable() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("finish-reconcile-competing-fresh");
    let client = lost_finish_client(&sim, FirstFinish::CompetingWriter).await;
    let result = client
        .files()
        .upload(
            &bucket,
            "finished",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::files::upload::UploadVerification::Unavailable
    );
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn sync_competing_upload_reports_unverified() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("sync-competing-finish");
    let client = lost_finish_client(&sim, FirstFinish::CompetingWriter).await;
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), vec![1; 5_000_001]).unwrap();
    let result = b2_sdk::sync::sync(
        &client,
        &bucket,
        "",
        root.path(),
        b2_sdk::sync::SyncOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(result.uploaded(), &["a"]);
    assert_eq!(result.unverified(), &["a"]);
    assert_eq!(result.bytes_uploaded(), 5_000_001);
}

#[cfg(feature = "simulator")]
#[derive(Debug)]
struct OrderedLostFinishes {
    inner: SmallPartSimulator,
    names: Mutex<std::collections::HashMap<String, String>>,
    lost: Mutex<std::collections::HashSet<String>>,
    second_ready: tokio::sync::Notify,
}

#[cfg(feature = "simulator")]
impl HttpTransport for OrderedLostFinishes {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async move {
            let path = request.uri().path().to_owned();
            if path.ends_with("b2_start_large_file") {
                let name = serde_json::from_slice::<serde_json::Value>(request.body()).unwrap()["fileName"].as_str().unwrap().to_owned();
                let response = self.inner.execute(request).await?;
                let id =
                    serde_json::from_slice::<serde_json::Value>(response.body()).unwrap()["fileId"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                self.names.lock().unwrap().insert(id, name);
                return Ok(response);
            }
            if path.ends_with("b2_finish_large_file") {
                let id =
                    serde_json::from_slice::<serde_json::Value>(request.body()).unwrap()["fileId"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                let first = self.lost.lock().unwrap().insert(id);
                let response = self.inner.execute(request).await?;
                if first {
                    return Err(TransportError::outcome_unknown("lost finish response"));
                }
                return Ok(response);
            }
            if path.ends_with("b2_get_file_info") {
                let id =
                    serde_json::from_slice::<serde_json::Value>(request.body()).unwrap()["fileId"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                let name = self.names.lock().unwrap().get(&id).cloned().unwrap();
                if name == "a" {
                    self.second_ready.notified().await;
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                } else {
                    self.second_ready.notify_one();
                }
            }
            self.inner.execute(request).await
        })
    }
    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        self.inner.execute_upload(request)
    }
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn sync_unverified_paths_are_sorted_after_out_of_order_completion() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("sync-unverified-sort");
    let transport = Arc::new(OrderedLostFinishes {
        inner: SmallPartSimulator(sim),
        names: Mutex::default(),
        lost: Mutex::default(),
        second_ready: tokio::sync::Notify::new(),
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    for name in ["a", "z"] {
        std::fs::write(root.path().join(name), vec![1; 5_000_001]).unwrap();
    }
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        b2_sdk::sync::sync(
            &client,
            &bucket,
            "",
            root.path(),
            b2_sdk::sync::SyncOptions::default().with_concurrency(2),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result.unverified(), &["a", "z"]);
    assert_eq!(result.uploaded(), &["a", "z"]);
    assert_eq!(result.bytes_uploaded(), 10_000_002);
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn sync_reports_only_unverified_among_mixed_uploads() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("sync-mixed-verification");
    let client = lost_finish_client(&sim, FirstFinish::CompetingWriter).await;
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), vec![1; 5_000_001]).unwrap();
    std::fs::write(root.path().join("z"), b"abc").unwrap();
    let result = b2_sdk::sync::sync(
        &client,
        &bucket,
        "",
        root.path(),
        b2_sdk::sync::SyncOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(result.uploaded(), &["a", "z"]);
    assert_eq!(result.unverified(), &["a"]);
    assert_eq!(result.bytes_uploaded(), 5_000_004);
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_unknown_length_competing() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("unknown-competing");
    let client = lost_finish_client(&sim, FirstFinish::CompetingWriter).await;
    let stream = b2_sdk::UploadStream::new(futures_util::stream::iter([
        Ok(Bytes::from(vec![1; 5_000_000])),
        Ok(Bytes::from_static(&[1])),
    ]));
    let digest =
        b2_sdk::types::Sha1Digest::from_hex("226499fa5550aa7c8bdc9bf23d3019cf42d80ed6").unwrap();
    let result = client
        .files()
        .upload(
            &bucket,
            "finished",
            stream,
            UploadOptions::default().with_whole_file_sha1(digest),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::files::upload::UploadVerification::Unavailable
    );
    assert_eq!(sim.calls().get("b2_get_file_info"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_unknown_length_lost_response() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("unknown-lost_response");
    let client = lost_finish_client(&sim, FirstFinish::LoseResponse).await;
    let stream = b2_sdk::UploadStream::new(futures_util::stream::iter([
        Ok(Bytes::from(vec![1; 5_000_000])),
        Ok(Bytes::from_static(&[1])),
    ]));
    let digest =
        b2_sdk::types::Sha1Digest::from_hex("226499fa5550aa7c8bdc9bf23d3019cf42d80ed6").unwrap();
    let result = client
        .files()
        .upload(
            &bucket,
            "finished",
            stream,
            UploadOptions::default().with_whole_file_sha1(digest),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::files::upload::UploadVerification::Unavailable
    );
    assert_eq!(sim.calls().get("b2_get_file_info"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_unknown_length_service_digest() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("unknown-service_digest");
    let client = lost_finish_client(&sim, FirstFinish::VerifiedContentSha1).await;
    let stream = b2_sdk::UploadStream::new(futures_util::stream::iter([
        Ok(Bytes::from(vec![1; 5_000_000])),
        Ok(Bytes::from_static(&[1])),
    ]));
    let digest =
        b2_sdk::types::Sha1Digest::from_hex("226499fa5550aa7c8bdc9bf23d3019cf42d80ed6").unwrap();
    let result = client
        .files()
        .upload(
            &bucket,
            "finished",
            stream,
            UploadOptions::default().with_whole_file_sha1(digest),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::files::upload::UploadVerification::Verified
    );
    assert_eq!(sim.calls().get("b2_get_file_info"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_fresh_wrong_length_preserves_timeout_without_cleanup() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("finish-reconcile-wrong-length");
    let client = lost_finish_client(&sim, FirstFinish::WrongLength).await;
    let error = client
        .files()
        .upload(
            &bucket,
            "finished",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Timeout);
    assert_eq!(error.orphaned_file_id(), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[cfg(feature = "simulator")]
async fn assert_finish_lookup_404_cleanup<B: b2_sdk::UploadBody>(body: B, resume: bool) {
    use b2_sdk::transport::{ScriptedFailure, Simulator};

    // The first finish never arrives, the retry fails, and the simulator
    // returns 404 when looking up the still-unfinished file.
    let sim = Simulator::new().with_failures(vec![
        ScriptedFailure::new(
            "b2_finish_large_file",
            1,
            400,
            "bad_request",
            "not finished",
        ),
        ScriptedFailure::new(
            "b2_cancel_large_file",
            1,
            403,
            "access_denied",
            "cleanup denied",
        ),
    ]);
    let bucket = sim.seed("finish-reconcile-missing");
    let client = lost_finish_client(&sim, FirstFinish::LoseRequest).await;
    let replayable = body.replayable();
    let error = client
        .files()
        .upload(
            &bucket,
            "unfinished",
            body,
            UploadOptions::default().with_resume(resume),
        )
        .await
        .unwrap_err();
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&2));
    assert_eq!(sim.calls().get("b2_get_file_info"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1)); // Only the retry arrived.
    let timeout = if replayable {
        &error
    } else {
        assert_eq!(error.kind(), b2_sdk::ErrorKind::NonReplayableUpload);
        std::error::Error::source(&error)
            .and_then(|source| source.downcast_ref::<b2_sdk::Error>())
            .expect("original finish error")
    };
    assert_eq!(timeout.kind(), b2_sdk::ErrorKind::Timeout, "{error:?}");
    assert_eq!(timeout.status(), None);
    assert_eq!(error.status(), None);

    let response = client
        .post_json(
            "b2_list_unfinished_large_files",
            Bytes::from(serde_json::json!({"bucketId": bucket}).to_string()),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    let files = page["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["fileName"], "unfinished");
    let id = files[0]["fileId"].as_str().expect("unfinished file ID");
    assert_eq!(
        error.orphaned_file_id().map(b2_sdk::types::FileId::as_str),
        Some(id)
    );
    assert_eq!(
        sim.calls().get("b2_cancel_large_file").copied(),
        (!resume).then_some(1)
    );
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_reconciliation_404_preserves_timeout() {
    assert_finish_lookup_404_cleanup(Bytes::from(vec![1; 5_000_001]), false).await;
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_reconciliation_404_reports_resumable_id() {
    assert_finish_lookup_404_cleanup(Bytes::from(vec![1; 5_000_001]), true).await;
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_reconciliation_404_reports_unknown_length_upload_id() {
    let stream = b2_sdk::UploadStream::new(futures_util::stream::iter([
        Ok(Bytes::from(vec![1; 5_000_000])),
        Ok(Bytes::from_static(b"x")),
    ]));
    assert_finish_lookup_404_cleanup(stream, false).await;
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_reconciliation_propagates_lookup_error_without_cleanup() {
    use b2_sdk::transport::{ScriptedFailure, Simulator};

    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_get_file_info",
        1,
        403,
        "access_denied",
        "lookup denied",
    )]);
    let bucket = sim.seed("finish-reconcile-denied");
    let client = lost_finish_client(&sim, FirstFinish::LoseResponse).await;
    let error = client
        .files()
        .upload(
            &bucket,
            "finished",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(403));
    assert_eq!(error.b2_code(), Some("access_denied"));
    assert_eq!(error.orphaned_file_id(), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_gateway_errors_preserve_status_without_cleanup() {
    for status in [500, 502, 504] {
        let sim = b2_sdk::transport::Simulator::new();
        let bucket = sim.seed("finish-gateway-error");
        let client = lost_finish_client(&sim, FirstFinish::GatewayError(status)).await;
        let error = client
            .files()
            .upload(
                &bucket,
                "finished",
                Bytes::from(vec![1; 5_000_001]),
                UploadOptions::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.status(), Some(status));
        assert_eq!(error.orphaned_file_id(), None, "HTTP {status}");
        assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
        assert_eq!(sim.calls().get("b2_get_file_info"), None);
        assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
    }
}

#[cfg(feature = "simulator")]
async fn resume_after_unknown_finish(
    first: FirstFinish,
    file_info: serde_json::Value,
) -> Result<b2_sdk::UploadResult, b2_sdk::Error> {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("resume-finish-race");
    let start = Request::post("/b2api/v4/b2_start_large_file")
        .header("authorization", "simulator-token")
        .body(Bytes::from(
            serde_json::json!({"bucketId":bucket,"fileName":"shared","contentType":"b2/x-auto","fileInfo":file_info})
                .to_string(),
        ))
        .unwrap();
    assert!(sim.execute(start).await.unwrap().status().is_success());
    let client = lost_finish_client(&sim, first).await;
    let result = client
        .files()
        .upload(
            &bucket,
            "shared",
            Bytes::from(vec![b'A'; 5_000_001]),
            UploadOptions::default().with_resume(true),
        )
        .await;
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_list_parts"), Some(&1));
    result
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_resume_rejects_competing_writers_bytes() {
    let error = resume_after_unknown_finish(FirstFinish::CompetingWriter, serde_json::json!({}))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Timeout);
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_resume_retry_accepts_matching_ordered_parts() {
    let file = resume_after_unknown_finish(FirstFinish::LoseRequest, serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(file.content_length, 5_000_001);
    assert_eq!(file.file_name, "shared");
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_resume_rejects_competing_bytes_with_matching_start_metadata() {
    let stored = "52e5fe9207d1563ca94fbcc6b241c81bd3ad595a"; // SHA-1 of writer A's bytes
    let error = resume_after_unknown_finish(
        FirstFinish::CompetingWriter,
        serde_json::json!({"large_file_sha1": stored}),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Timeout);
}

#[cfg(feature = "simulator")]
struct UnfusedSource {
    large: bool,
}
#[cfg(feature = "simulator")]
impl b2_sdk::files::upload::UploadBody for UnfusedSource {
    fn len(&self) -> Option<u64> {
        if self.large { None } else { Some(3) }
    }
    fn replayable(&self) -> bool {
        false
    }
    fn checksum(&self) -> Option<b2_sdk::types::Sha1Digest> {
        if self.large {
            None
        } else {
            Some(
                b2_sdk::types::Sha1Digest::from_hex("a9993e364706816aba3e25717850c26c9cd0d89d")
                    .unwrap(),
            )
        }
    }
    fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        let large = self.large;
        Box::pin(async move {
            let stream = futures_util::stream::unfold(0, move |state| async move {
                match (large, state) {
                    (false, 0) => Some((Ok(Bytes::from_static(b"abc")), 1)),
                    (true, 0) => Some((Ok(Bytes::from(vec![1; 5_000_000])), 1)),
                    (true, 1) => Some((Ok(Bytes::from_static(b"x")), 2)),
                    _ => None,
                }
            });
            Ok(Box::pin(stream) as RequestBody)
        })
    }
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn unknown_unfused_stream_is_not_polled_after_eof() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("unfused-large");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let result = client
        .files()
        .upload(
            &bucket,
            "large",
            UnfusedSource { large: true },
            UploadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&2));
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn known_checksum_unfused_stream_is_not_polled_after_eof() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("unfused-small");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let result = client
        .files()
        .upload(
            &bucket,
            "small",
            UnfusedSource { large: false },
            UploadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 3);
    assert_eq!(sim.calls().get("b2_upload_file"), Some(&1));
}

#[test]
fn upload_types_are_available_at_the_crate_root() {
    use b2_sdk::{UploadBody, UploadFile, UploadOptions, UploadResult, UploadVerification};
    fn accepts_body<T: UploadBody>() {}
    accepts_body::<Bytes>();
    let _ = std::any::type_name::<UploadFile>();
    let _ = std::any::type_name::<UploadOptions>();
    let _ = std::any::type_name::<UploadResult>();
    assert_eq!(UploadVerification::Verified, UploadVerification::Verified);
}

#[tokio::test]
async fn nonreplayable_error_preserves_retry_after_metadata() {
    let mock = Arc::new(UploadMock::default());
    mock.responses
        .lock()
        .unwrap()
        .push_back((429, "slow down".into(), Some("3".into())));
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let error = client
        .files()
        .upload(&bucket, "file", SinglePass, UploadOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::NonReplayableUpload);
    assert_eq!(error.status(), Some(429));
    assert_eq!(error.retry_after(), Some(std::time::Duration::from_secs(3)));
    assert!(!error.is_retryable());
    assert_eq!(*mock.upload_attempts.lock().unwrap(), 1);
}

#[tokio::test]
async fn nonreplayable_upload_fetches_fresh_url_instead_of_stale_pool() {
    #[derive(Debug, Default)]
    struct StalePool {
        base: UploadMock,
        attempts: std::sync::atomic::AtomicUsize,
    }
    impl HttpTransport for StalePool {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.base.execute(request)
        }
        fn execute_upload(
            &self,
            request: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let attempt = self
                .attempts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if attempt > 0 && request.uri().path().ends_with("/1") {
                Box::pin(async {
                    Ok(Response::builder()
                        .status(401)
                        .body(Bytes::from_static(
                            br#"{"code":"bad_auth_token","message":"expired","status":401}"#,
                        ))
                        .unwrap())
                })
            } else {
                self.base.execute_upload(request)
            }
        }
    }
    let mock = Arc::new(StalePool::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    client
        .files()
        .upload(
            &bucket,
            "first",
            Bytes::from_static(b"abc"),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    client
        .files()
        .upload(&bucket, "single-pass", SinglePass, UploadOptions::default())
        .await
        .unwrap();
    assert_eq!(
        mock.base.api.lock().unwrap().len(),
        2,
        "a fresh URL is fetched before opening the single-pass source"
    );
    let uploads = mock.base.uploads.lock().unwrap();
    assert_ne!(uploads[0].0, uploads[1].0);
    assert_eq!(mock.attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[test]
fn upload_token_breaking_change_documents_migration() {
    let changelog = include_str!("../CHANGELOG.md");
    assert!(
        changelog.lines().any(|line| {
            [
                "**Breaking:**",
                "authorization_token.expose()",
                "Serialize",
                "next SemVer-breaking release",
            ]
            .iter()
            .all(|m| line.contains(m))
        }),
        "missing migration notice"
    );
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn untouched_nonreplayable_source_keeps_retryable_url_failure() {
    struct Unopened(Arc<std::sync::atomic::AtomicUsize>);
    impl b2_sdk::UploadBody for Unopened {
        fn len(&self) -> Option<u64> {
            Some(1)
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async {
                Ok(Box::pin(futures_util::stream::once(async {
                    Ok(Bytes::from_static(b"x"))
                })) as RequestBody)
            })
        }
    }
    let failures = (1..=5)
        .map(|n| {
            b2_sdk::transport::ScriptedFailure::new(
                "b2_get_upload_url",
                n,
                503,
                "service_unavailable",
                "unavailable",
            )
        })
        .collect();
    let sim = b2_sdk::transport::Simulator::new().with_failures(failures);
    let bucket = sim.seed("unopened-source");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let error = client
        .files()
        .upload(
            &bucket,
            "file",
            Unopened(opens.clone()),
            UploadOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(error.status(), Some(503));
    assert!(error.is_retryable(), "source was never opened: {error:?}");
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn lost_small_upload_response_can_leave_two_versions() {
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Debug)]
    struct LoseFirstResponse {
        sim: b2_sdk::transport::Simulator,
        first: AtomicBool,
        first_id: Mutex<Option<String>>,
    }
    impl HttpTransport for LoseFirstResponse {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.sim.execute(request)
        }
        fn execute_upload(
            &self,
            request: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async move {
                let response = self.sim.execute_upload(request).await?;
                if !self.first.swap(true, Ordering::SeqCst) {
                    assert!(response.status().is_success());
                    let json: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
                    *self.first_id.lock().unwrap() =
                        Some(json["fileId"].as_str().unwrap().to_owned());
                    return Err(TransportError::outcome_unknown(
                        "response lost after upload",
                    ));
                }
                Ok(response)
            })
        }
    }

    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("lost-upload-response");
    let transport = Arc::new(LoseFirstResponse {
        sim: sim.clone(),
        first: AtomicBool::new(false),
        first_id: Mutex::new(None),
    });
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(transport.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let result = client
        .files()
        .upload(
            &bucket,
            "object",
            Bytes::from_static(b"abc"),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    let first_id = transport.first_id.lock().unwrap().clone().unwrap();
    assert_ne!(result.file_id.as_str(), first_id);
    let response = client
        .post_json(
            "b2_list_file_versions",
            Bytes::from(
                serde_json::json!({"bucketId":bucket,"startFileName":"object"}).to_string(),
            ),
        )
        .await
        .unwrap();
    assert!(response.status().is_success());
    let listing: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    let files = listing["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0]["fileId"], result.file_id.as_str());
    assert_eq!(files[1]["fileId"], first_id);
    assert_eq!(sim.calls().get("b2_upload_file"), Some(&2));
}

#[tokio::test]
async fn declared_upload_length_must_match_source_in_both_directions() {
    struct DeclaredLength(u64);
    impl b2_sdk::UploadBody for DeclaredLength {
        fn len(&self) -> Option<u64> {
            Some(self.0)
        }

        fn replayable(&self) -> bool {
            true
        }

        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            Box::pin(async {
                let stream: RequestBody =
                    Box::pin(futures_util::stream::iter([Ok(Bytes::from_static(b"abc"))]));
                Ok(stream)
            })
        }
    }

    for (length, kind) in [
        (2, std::io::ErrorKind::InvalidData),
        (4, std::io::ErrorKind::UnexpectedEof),
    ] {
        let mock = Arc::new(UploadMock::default());
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(mock.clone()),
        )
        .await
        .unwrap();
        let err = client
            .files()
            .upload(
                &BucketId::new("4a48fe8875c6214145260818").unwrap(),
                "wrong-length.txt",
                DeclaredLength(length),
                UploadOptions::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind(), b2_sdk::ErrorKind::StreamIo);
        let cause = std::error::Error::source(&err).unwrap();
        assert_eq!(cause.downcast_ref::<std::io::Error>().unwrap().kind(), kind);
        assert!(mock.uploads.lock().unwrap().is_empty());
        assert_eq!(*mock.upload_attempts.lock().unwrap(), 1);
    }
}

#[tokio::test]
async fn invalid_upload_metadata_fails_before_getting_an_upload_url() {
    use b2_sdk::files::retention::FileRetention;
    use b2_sdk::types::{LegalHold, RetentionMode};

    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    for (options, diagnostic) in [
        (
            UploadOptions::default().with_file_info("", "value"),
            "empty file information name",
        ),
        (
            UploadOptions::default()
                .with_file_info("Tag", "one")
                .with_file_info("tag", "two"),
            "duplicate file information name",
        ),
        (
            UploadOptions::default().with_content_type("text/plain\n"),
            "invalid upload content type",
        ),
        (
            UploadOptions::default().with_legal_hold(LegalHold::Unknown("future".into())),
            "unknown legal hold",
        ),
        (
            UploadOptions::default().with_retention(FileRetention::new(
                RetentionMode::Governance,
                std::time::UNIX_EPOCH - std::time::Duration::from_secs(1),
            )),
            "retention precedes Unix epoch",
        ),
    ] {
        let err = client
            .files()
            .upload(&bucket, "valid.txt", Bytes::from_static(b"abc"), options)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), b2_sdk::ErrorKind::InvalidConfig);
        assert!(err.to_string().contains(diagnostic), "{err}");
    }
    assert!(mock.api.lock().unwrap().is_empty());
    assert_eq!(*mock.upload_attempts.lock().unwrap(), 0);
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn unknown_length_checksum_mismatch_never_finalizes_the_object() {
    use b2_sdk::transport::Simulator;
    use b2_sdk::types::Sha1Digest;
    let expected = Sha1Digest::from_hex("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();
    for size in [3, 5_000_000, 5_000_001] {
        let sim = Simulator::new();
        let bucket = sim.seed("unknown-checksum");
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new()
                .with_transport(Arc::new(sim.clone()))
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        let body = b2_sdk::UploadStream::new(futures_util::stream::iter([
            Ok(Bytes::new()),
            Ok(Bytes::from(vec![b'x'; size])),
            Ok(Bytes::new()),
        ]));
        assert_eq!(b2_sdk::UploadBody::is_empty(&body), None);
        let error = client
            .files()
            .upload(
                &bucket,
                "object",
                body,
                UploadOptions::default()
                    .with_part_size(5_000_000)
                    .with_whole_file_sha1(expected),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
        assert!(
            error
                .to_string()
                .contains("upload source checksum did not match")
        );
        let calls = sim.calls();
        assert_eq!(
            calls.get("b2_start_large_file"),
            (size > 5_000_000).then_some(&1)
        );
        assert_eq!(
            calls.get("b2_cancel_large_file"),
            (size > 5_000_000).then_some(&1)
        );
        assert_eq!(calls.get("b2_upload_file"), None);
        assert_eq!(calls.get("b2_finish_large_file"), None);
    }
}

#[tokio::test]
async fn opening_upload_file_requires_a_regular_file_and_reports_disappearance() {
    use b2_sdk::{UploadBody, UploadFile};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    let error = UploadFile::open(dir.path()).await.unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    std::fs::write(&path, b"").unwrap();
    let file = UploadFile::open(&path).await.unwrap();
    assert_eq!(file.is_empty(), Some(true));
    std::fs::remove_file(&path).unwrap();
    let mock = Arc::new(UploadMock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let err = client
        .files()
        .upload(
            &BucketId::new("4a48fe8875c6214145260818").unwrap(),
            "gone",
            file,
            UploadOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), b2_sdk::ErrorKind::StreamIo);
    let cause = std::error::Error::source(&err)
        .unwrap()
        .downcast_ref::<std::io::Error>()
        .unwrap();
    assert_eq!(cause.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(*mock.upload_attempts.lock().unwrap(), 0);
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn malformed_part_endpoints_cause_cleanup_before_uploading_parts() {
    use b2_sdk::ErrorKind;
    use b2_sdk::transport::{ScriptedFailure, Simulator};

    for (status, body, kind, diagnostic) in [
        (
            403,
            r#"{"code":"access_denied","message":"denied"}"#,
            ErrorKind::Api,
            "access_denied",
        ),
        (
            200,
            "not json",
            ErrorKind::Serialization,
            "invalid part endpoint response",
        ),
        (
            200,
            r#"{"authorizationToken":"token"}"#,
            ErrorKind::Serialization,
            "missing part upload URL",
        ),
        (
            200,
            r#"{"uploadUrl":"http://b2sim.invalid/upload/part"}"#,
            ErrorKind::Serialization,
            "missing part upload token",
        ),
        (
            200,
            r#"{"fileId":"4_zbkt000000000000000000001_f0000000000000002","uploadUrl":"http://b2sim.invalid/upload/part","authorizationToken":"bad\ntoken"}"#,
            ErrorKind::InvalidConfig,
            "invalid part token",
        ),
    ] {
        let simulator = Simulator::new().with_failures(vec![ScriptedFailure {
            endpoint: "b2_get_upload_part_url".into(),
            nth: 1,
            status,
            body: body.into(),
        }]);
        let bucket = simulator.seed("bad-part-endpoint");
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new()
                .with_transport(Arc::new(simulator.clone()))
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        let error = client
            .files()
            .upload(
                &bucket,
                "multipart",
                Bytes::from(vec![1; 5_000_001]),
                UploadOptions::default()
                    .with_part_size(5_000_000)
                    .with_concurrency(1)
                    .with_resume(false),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert!(error.to_string().contains(diagnostic), "{error}");
        assert!(error.orphaned_file_id().is_none());
        assert_eq!(simulator.calls().get("b2_cancel_large_file"), Some(&1));
        assert_eq!(simulator.calls().get("b2_upload_part"), None);
        assert_eq!(simulator.calls().get("b2_finish_large_file"), None);
    }
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn unknown_length_resume_reports_all_conflicting_unfinished_ids() {
    use b2_sdk::transport::Simulator;
    let sim = Simulator::new();
    let bucket = sim.seed("unknown-resume-conflict");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let mut existing = Vec::new();
    for _ in 0..2 {
        let payload =
            serde_json::json!({"bucketId":bucket,"fileName":"object","contentType":"b2/x-auto"});
        let reply = client
            .post_json("b2_start_large_file", Bytes::from(payload.to_string()))
            .await
            .unwrap();
        assert_eq!(reply.status(), http::StatusCode::OK);
        let metadata: serde_json::Value = serde_json::from_slice(reply.body()).unwrap();
        existing.push(metadata["fileId"].as_str().unwrap().to_owned());
    }
    let body = b2_sdk::UploadStream::new(futures_util::stream::iter([Ok(Bytes::from(vec![
            1;
            5_000_001
        ]))]));
    let error = client
        .files()
        .upload(
            &bucket,
            "object",
            body,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    for id in existing {
        assert!(error.to_string().contains(&id));
    }
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&2));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
    assert_eq!(sim.calls().get("b2_get_upload_part_url"), None);
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn invalid_whole_file_upload_url_replies_are_never_used() {
    use b2_sdk::ErrorKind;
    use b2_sdk::transport::{ScriptedFailure, Simulator};

    for (status, body, kind, diagnostic) in [
        (
            403,
            r#"{"code":"access_denied","message":"denied"}"#,
            ErrorKind::Api,
            "access_denied",
        ),
        (
            200,
            "not json",
            ErrorKind::Serialization,
            "invalid upload endpoint response",
        ),
        (
            200,
            r#"{"bucketId":"BUCKET_ID","uploadUrl":"http://b2sim.invalid/upload","authorizationToken":"bad\nvalue"}"#,
            ErrorKind::InvalidConfig,
            "invalid upload authorization token",
        ),
    ] {
        let sim = Simulator::new();
        let bucket = sim.seed("invalid-whole-file-upload-url");
        let sim = sim.with_failures(vec![ScriptedFailure {
            endpoint: "b2_get_upload_url".into(),
            nth: 1,
            status,
            body: body.replace("BUCKET_ID", bucket.as_str()),
        }]);
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new()
                .with_transport(Arc::new(sim.clone()))
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        let error = client
            .files()
            .upload(
                &bucket,
                "file",
                Bytes::from_static(b"abc"),
                UploadOptions::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert!(error.to_string().contains(diagnostic), "{error}");
        assert_eq!(sim.calls().get("b2_get_upload_url"), Some(&1));
        assert_eq!(sim.calls().get("b2_upload_file"), None);
    }
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn multipart_preserves_malformed_start_and_finish_diagnostics() {
    use b2_sdk::ErrorKind;
    use b2_sdk::transport::{ScriptedFailure, Simulator};

    for (endpoint, status, body, kind, message, cancels) in [
        (
            "b2_start_large_file",
            200,
            r#"["no-named-id"]"#,
            ErrorKind::Serialization,
            "invalid start large file response",
            false,
        ),
        (
            "b2_finish_large_file",
            200,
            r#"{"fileId":"only-id"}"#,
            ErrorKind::Serialization,
            "invalid finish response",
            false,
        ),
        (
            "b2_finish_large_file",
            400,
            r#"{"code":"bad_request","message":"rejected finish"}"#,
            ErrorKind::Api,
            "bad_request",
            true,
        ),
        (
            "b2_finish_large_file",
            403,
            r#"{"code":"access_denied","message":"denied"}"#,
            ErrorKind::Api,
            "access_denied",
            true,
        ),
    ] {
        let sim = Simulator::new().with_failures(vec![ScriptedFailure {
            endpoint: endpoint.into(),
            nth: 1,
            status,
            body: body.into(),
        }]);
        let bucket = sim.seed("multipart-invalid-response");
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new()
                .with_transport(Arc::new(sim.clone()))
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        let error = client
            .files()
            .upload(
                &bucket,
                "object",
                Bytes::from(vec![1; 5_000_001]),
                UploadOptions::default()
                    .with_part_size(5_000_000)
                    .with_resume(false),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert!(error.to_string().contains(message), "{error}");
        assert_eq!(sim.calls().get(endpoint), Some(&1));
        assert_eq!(
            sim.calls().get("b2_cancel_large_file"),
            cancels.then_some(&1)
        );
        assert_eq!(
            sim.calls().get("b2_upload_part"),
            (endpoint == "b2_finish_large_file").then_some(&2)
        );
    }
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn multipart_checks_for_trailing_bytes_before_finish() {
    struct TrailingBody {
        separate: bool,
    }
    impl b2_sdk::UploadBody for TrailingBody {
        fn len(&self) -> Option<u64> {
            Some(5_000_001)
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            let chunks = if self.separate {
                vec![
                    Ok(Bytes::new()),
                    Ok(Bytes::from(vec![1; 5_000_001])),
                    Ok(Bytes::from_static(b"x")),
                ]
            } else {
                vec![Ok(Bytes::from(vec![1; 5_000_002]))]
            };
            Box::pin(async move {
                let stream: RequestBody = Box::pin(futures_util::stream::iter(chunks));
                Ok(stream)
            })
        }
    }

    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("multipart-trailing");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    for separate in [false, true] {
        let error = client
            .files()
            .upload(
                &bucket,
                "object",
                TrailingBody { separate },
                UploadOptions::default()
                    .with_part_size(5_000_000)
                    .with_resume(false),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
        assert!(
            error
                .to_string()
                .contains("upload body exceeds declared length")
        );
    }
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&2));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&2));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn unknown_length_lookahead_propagates_failure_without_starting_a_file() {
    let sim = b2_sdk::transport::Simulator::new();
    let bucket = sim.seed("failed-lookahead");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let stream = b2_sdk::UploadStream::new(futures_util::stream::iter([
        Ok(Bytes::from(vec![1; 5_000_000])),
        Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "lookahead failed",
        )),
    ]));
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            stream,
            UploadOptions::default().with_part_size(5_000_000),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    let io = std::error::Error::source(&error)
        .unwrap()
        .downcast_ref::<std::io::Error>()
        .unwrap();
    assert_eq!(io.kind(), std::io::ErrorKind::BrokenPipe);
    assert_eq!(io.to_string(), "lookahead failed");
    assert_eq!(sim.calls().get("b2_start_large_file"), None);
    assert_eq!(sim.calls().get("b2_upload_file"), None);
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn multipart_stream_reserves_checksum_metadata_and_finishes_at_an_exact_boundary() {
    use b2_sdk::files::upload::UploadVerification;
    use b2_sdk::transport::Simulator;
    use b2_sdk::{UploadBody, UploadStream};
    use sha1::{Digest, Sha1};

    let sim = Simulator::new();
    let bucket = sim.seed("unknown-exact-boundary");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let slab = Bytes::from(vec![1; 5_000_000]);
    let tail = Bytes::from(vec![2; 5_000_000]);
    let mut hasher = Sha1::new();
    hasher.update(&slab);
    hasher.update(&tail);
    let digest = b2_sdk::types::Sha1Digest(hasher.finalize().into());
    let options = UploadOptions::default()
        .with_part_size(5_000_000)
        .with_whole_file_sha1(digest);
    let full_info = (0..10).fold(options.clone(), |options, i| {
        options.with_file_info(format!("field-{i}"), "value")
    });
    let body = || {
        UploadStream::new(futures_util::stream::iter([
            Ok(slab.clone()),
            Ok(tail.clone()),
        ]))
    };
    let unavailable = body();
    assert_eq!(unavailable.is_empty(), None);
    assert_eq!(format!("{unavailable:?}"), "UploadStream(<stream>)");
    let error = client
        .files()
        .upload(&bucket, "object", unavailable, full_info)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(
        error
            .to_string()
            .contains("large upload needs one file information slot for SHA-1")
    );
    assert_eq!(sim.calls().get("b2_start_large_file"), None);

    let result = client
        .files()
        .upload(&bucket, "object", body(), options)
        .await
        .unwrap();
    assert_eq!(
        result.whole_file_verification(),
        UploadVerification::Verified
    );
    assert_eq!(result.version().content_length, 10_000_000);
    assert_eq!(
        result.version().file_info["large_file_sha1"],
        digest.to_string()
    );
    assert_eq!(result.into_version().file_name, "object");
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&2));
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[cfg(feature = "simulator")]
#[tokio::test(start_paused = true)]
async fn multipart_finish_retries_transient_503_before_cleanup() {
    use b2_sdk::transport::{ScriptedFailure, Simulator};
    let failures = u64::from(b2_sdk::retry::RetryPolicy::default().api_tries);
    let sim = Simulator::new().with_failures(
        (1..=failures)
            .map(|nth| {
                ScriptedFailure::new(
                    "b2_finish_large_file",
                    nth,
                    503,
                    "service_unavailable",
                    "busy",
                )
            })
            .collect(),
    );
    let bucket = sim.seed("finish-retry");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(SmallPartSimulator(sim.clone())))
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    client
        .files()
        .upload(
            &bucket,
            "retry",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        sim.calls().get("b2_finish_large_file"),
        Some(&(failures + 1))
    );
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[tokio::test]
async fn built_in_upload_sources_reopen_and_limit_ranges() {
    use b2_sdk::files::upload::ReplayableSource;
    use b2_sdk::{UploadBody, UploadFile};
    use futures_util::TryStreamExt;

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("source");
    let data: Vec<u8> = (0..150_000).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &data).unwrap();
    let bytes = Bytes::copy_from_slice(&data);
    let file = UploadFile::open(&path).await.unwrap();
    for source in [&bytes as &dyn UploadBody, &file as &dyn UploadBody] {
        let reopened = source.reopen().expect("source must be reopenable");
        let full = reopened
            .open()
            .await
            .unwrap()
            .try_fold(Vec::new(), |mut data, chunk| async move {
                data.extend_from_slice(&chunk);
                Ok(data)
            })
            .await
            .unwrap();
        assert_eq!(full.as_slice(), data.as_slice());
        let ranged = source.range_source().expect("source must support ranges");
        let actual = ranged
            .open_range(17, 100_000)
            .await
            .unwrap()
            .try_fold(Vec::new(), |mut data, chunk| async move {
                data.extend_from_slice(&chunk);
                Ok(data)
            })
            .await
            .unwrap();
        assert_eq!(actual.as_slice(), &data[17..100_017]);
    }
    let actual = ReplayableSource::open_range(&file, 19, 90_000)
        .await
        .unwrap()
        .try_fold(Vec::new(), |mut data, chunk| async move {
            data.extend_from_slice(&chunk);
            Ok(data)
        })
        .await
        .unwrap();
    assert_eq!(actual.as_slice(), &data[19..90_019]);
}
