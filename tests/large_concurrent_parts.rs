#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
//! Concurrency contracts use a simulator and a transport that forces out-of-order completion.
use b2_sdk::transport::{BoxFuture, HttpTransport, RequestBody, Simulator, TransportError};
use b2_sdk::{Client, ClientOptions, UploadOptions};
use bytes::Bytes;
use http::{Request, Response};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug)]
struct Overlap {
    sim: Simulator,
    active: AtomicUsize,
    peak: AtomicUsize,
    second_done: tokio::sync::Notify,
    completions: Mutex<Vec<u32>>,
    finish: Mutex<Vec<serde_json::Value>>,
}
struct Active<'a>(&'a AtomicUsize);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
impl HttpTransport for Overlap {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let auth = request.uri().path().ends_with("b2_authorize_account");
        if request.uri().path().ends_with("b2_finish_large_file") {
            self.finish
                .lock()
                .unwrap()
                .push(serde_json::from_slice(request.body()).unwrap());
        }
        Box::pin(async move {
            let response = self.sim.execute(request).await?;
            if !auth {
                return Ok(response);
            }
            let (parts, bytes) = response.into_parts();
            let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            value["apiInfo"]["storageApi"]["recommendedPartSize"] = serde_json::json!(5_000_000);
            Ok(Response::from_parts(parts, Bytes::from(value.to_string())))
        })
    }
    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let number: u32 = request.headers()["x-bz-part-number"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        Box::pin(async move {
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(active, Ordering::SeqCst);
            let _guard = Active(&self.active);
            if number == 1 {
                self.second_done.notified().await;
            }
            let response = self.sim.execute_upload(request).await?;
            self.completions.lock().unwrap().push(number);
            if number == 2 {
                self.second_done.notify_one();
            }
            Ok(response)
        })
    }
}

#[tokio::test(start_paused = true)]
async fn concurrent_parts_overlap_and_finish_in_part_order() {
    let sim = Simulator::new();
    let bucket = sim.seed("concurrent-overlap");
    let transport = Arc::new(Overlap {
        sim,
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        second_done: tokio::sync::Notify::new(),
        completions: Mutex::new(Vec::new()),
        finish: Mutex::new(Vec::new()),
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
    let mut input = vec![1; 5_000_000];
    input.extend(vec![2; 5_000_000]);
    input.push(3);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        client.files().upload(
            &bucket,
            "overlap",
            Bytes::from(input),
            UploadOptions::default().with_concurrency(2),
        ),
    )
    .await
    .expect("parts did not overlap")
    .unwrap();
    assert_eq!(result.content_length, 10_000_001);
    assert_eq!(transport.peak.load(Ordering::SeqCst), 2);
    let completions = transport.completions.lock().unwrap();
    let first = completions.iter().position(|n| *n == 1).unwrap();
    let second = completions.iter().position(|n| *n == 2).unwrap();
    assert!(
        second < first,
        "the mock must actually complete part 2 first"
    );
    let finish = transport.finish.lock().unwrap();
    assert_eq!(
        finish[0]["partSha1Array"],
        serde_json::json!([
            "3156039fd71e182ec1edcddda5c0071339cc4d5e",
            "fd757460e7fe15a783d8d772e9bfe26d6fd9d5f7",
            "9842926af7ca0a8cca12604f945414f07b01e13d"
        ])
    );
}

#[tokio::test]
async fn invalid_concurrency_fails_before_upload_requests() {
    let sim = Simulator::new();
    let bucket = sim.seed("concurrent-bounds");
    let transport = Arc::new(Overlap {
        sim: sim.clone(),
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        second_done: tokio::sync::Notify::new(),
        completions: Mutex::new(Vec::new()),
        finish: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    for limit in [0, 33] {
        let before = sim.calls();
        let result = client
            .files()
            .upload(
                &bucket,
                "bad",
                Bytes::new(),
                UploadOptions::default().with_concurrency(limit),
            )
            .await;
        assert!(matches!(result, Err(ref e) if e.kind() == b2_sdk::ErrorKind::InvalidConfig));
        assert_eq!(sim.calls(), before);
    }
}

struct Unknown(Bytes);
impl b2_sdk::UploadBody for Unknown {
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

#[derive(Debug)]
struct SinglePassProbe {
    sim: Simulator,
    active: AtomicUsize,
    peak: AtomicUsize,
    source_dropped: Option<Arc<AtomicUsize>>,
    finish: Mutex<Vec<serde_json::Value>>,
}
impl HttpTransport for SinglePassProbe {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let auth = request.uri().path().ends_with("b2_authorize_account");
        if request.uri().path().ends_with("b2_finish_large_file") {
            self.finish
                .lock()
                .unwrap()
                .push(serde_json::from_slice(request.body()).unwrap());
        }
        Box::pin(async move {
            let response = self.sim.execute(request).await?;
            if !auth {
                return Ok(response);
            }
            let (parts, bytes) = response.into_parts();
            let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            value["apiInfo"]["storageApi"]["recommendedPartSize"] = serde_json::json!(5_000_000);
            Ok(Response::from_parts(parts, Bytes::from(value.to_string())))
        })
    }
    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async move {
            if let Some(dropped) = &self.source_dropped {
                assert_eq!(
                    dropped.load(Ordering::SeqCst),
                    1,
                    "oversized source chunk must be released before uploading a part"
                );
            }
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(active, Ordering::SeqCst);
            let _guard = Active(&self.active);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            self.sim.execute_upload(request).await
        })
    }
}

#[tokio::test(start_paused = true)]
async fn single_pass_keeps_only_one_part_in_flight() {
    let sim = Simulator::new();
    let bucket = sim.seed("single-pass-memory-bound");
    let transport = Arc::new(SinglePassProbe {
        sim,
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        source_dropped: None,
        finish: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "key",
        ClientOptions::new()
            .with_transport(transport.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let mut bytes = vec![3; 10_000_000];
    bytes.push(4);
    client
        .files()
        .upload(
            &bucket,
            "single-pass",
            Unknown(Bytes::from(bytes)),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(4)
                .with_resume(false),
        )
        .await
        .unwrap();
    assert_eq!(transport.peak.load(Ordering::SeqCst), 1);
}

struct DropOwner {
    bytes: Vec<u8>,
    dropped: Arc<AtomicUsize>,
}
impl AsRef<[u8]> for DropOwner {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}
impl Drop for DropOwner {
    fn drop(&mut self) {
        self.dropped.fetch_add(1, Ordering::SeqCst);
    }
}
struct OversizedSinglePass(std::sync::Mutex<Option<Bytes>>);
impl b2_sdk::UploadBody for OversizedSinglePass {
    fn len(&self) -> Option<u64> {
        Some(10_000_001)
    }
    fn replayable(&self) -> bool {
        false
    }
    fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        let bytes = self.0.lock().unwrap().take().unwrap();
        Box::pin(async move {
            Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as RequestBody)
        })
    }
}
#[tokio::test(start_paused = true)]
async fn oversized_single_pass_chunk_spills_before_first_part() {
    let sim = Simulator::new();
    let bucket = sim.seed("single-pass-overflow");
    let dropped = Arc::new(AtomicUsize::new(0));
    let transport = Arc::new(SinglePassProbe {
        sim,
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        source_dropped: Some(dropped.clone()),
        finish: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "key",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let bytes = Bytes::from_owner(DropOwner {
        bytes: vec![7; 10_000_001],
        dropped: dropped.clone(),
    });
    client
        .files()
        .upload(
            &bucket,
            "oversized",
            OversizedSinglePass(std::sync::Mutex::new(Some(bytes))),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(4)
                .with_resume(false),
        )
        .await
        .unwrap();
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn unknown_length_stream_uploads_parts_sequentially() {
    let sim = Simulator::new();
    let bucket = sim.seed("unknown-concurrent-overlap");
    let transport = Arc::new(SinglePassProbe {
        sim,
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        source_dropped: None,
        finish: Mutex::new(Vec::new()),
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
    let mut input = vec![1; 5_000_000];
    input.extend(vec![2; 5_000_000]);
    input.push(3);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        client.files().upload(
            &bucket,
            "unknown",
            Unknown(Bytes::from(input)),
            UploadOptions::default().with_concurrency(2),
        ),
    )
    .await
    .expect("unknown stream upload stalled")
    .unwrap();
    assert_eq!(result.content_length, 10_000_001);
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::UploadVerification::Unavailable
    );
    assert_eq!(transport.peak.load(Ordering::SeqCst), 1);
    assert_eq!(
        transport.finish.lock().unwrap()[0]["partSha1Array"],
        serde_json::json!([
            "3156039fd71e182ec1edcddda5c0071339cc4d5e",
            "fd757460e7fe15a783d8d772e9bfe26d6fd9d5f7",
            "9842926af7ca0a8cca12604f945414f07b01e13d"
        ])
    );
}

#[derive(Debug)]
struct FirstFourGate {
    sim: Simulator,
    active: AtomicUsize,
    peak: AtomicUsize,
    barrier: tokio::sync::Barrier,
}
impl HttpTransport for FirstFourGate {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let auth = request.uri().path().ends_with("b2_authorize_account");
        Box::pin(async move {
            let response = self.sim.execute(request).await?;
            if !auth {
                return Ok(response);
            }
            let (parts, bytes) = response.into_parts();
            let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            value["apiInfo"]["storageApi"]["recommendedPartSize"] = serde_json::json!(5_000_000);
            Ok(Response::from_parts(parts, Bytes::from(value.to_string())))
        })
    }
    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let number: u32 = request.headers()["x-bz-part-number"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        Box::pin(async move {
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(active, Ordering::SeqCst);
            let _guard = Active(&self.active);
            if number <= 4 {
                self.barrier.wait().await;
            }
            self.sim.execute_upload(request).await
        })
    }
}

#[tokio::test(start_paused = true)]
async fn default_concurrency_allows_four_parts_in_flight() {
    let sim = Simulator::new();
    let bucket = sim.seed("default-concurrency");
    let transport = Arc::new(FirstFourGate {
        sim,
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        barrier: tokio::sync::Barrier::new(4),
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
    let file = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        client.files().upload(
            &bucket,
            "four",
            Bytes::from(vec![4; 15_000_001]),
            UploadOptions::default(),
        ),
    )
    .await
    .expect("default did not allow four in-flight parts")
    .unwrap();
    assert_eq!(file.content_length, 15_000_001);
    assert_eq!(transport.peak.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn concurrency_range_includes_one_and_thirty_two() {
    let sim = Simulator::new();
    let bucket = sim.seed("valid-concurrency");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    for limit in [1, 32] {
        client
            .files()
            .upload(
                &bucket,
                "valid",
                Bytes::new(),
                UploadOptions::default().with_concurrency(limit),
            )
            .await
            .unwrap();
    }
    assert_eq!(sim.calls().get("b2_upload_file"), Some(&2));
}

#[derive(Debug)]
struct FailureGate {
    sim: Simulator,
    active: AtomicUsize,
    peak: AtomicUsize,
    barrier: tokio::sync::Barrier,
    active_at_cancel: Mutex<Vec<usize>>,
}
impl HttpTransport for FailureGate {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let auth = request.uri().path().ends_with("b2_authorize_account");
        if request.uri().path().ends_with("b2_cancel_large_file") {
            self.active_at_cancel
                .lock()
                .unwrap()
                .push(self.active.load(Ordering::SeqCst));
        }
        Box::pin(async move {
            let response = self.sim.execute(request).await?;
            if !auth {
                return Ok(response);
            }
            let (parts, bytes) = response.into_parts();
            let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            value["apiInfo"]["storageApi"]["recommendedPartSize"] = serde_json::json!(5_000_000);
            Ok(Response::from_parts(parts, Bytes::from(value.to_string())))
        })
    }
    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let number: u32 = request.headers()["x-bz-part-number"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        Box::pin(async move {
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(active, Ordering::SeqCst);
            let _guard = Active(&self.active);
            self.barrier.wait().await;
            if number == 1 {
                Ok(Response::builder()
                    .status(403)
                    .body(Bytes::from_static(
                        br#"{"code":"access_denied","message":"part denied","status":403}"#,
                    ))
                    .unwrap())
            } else {
                std::future::pending().await
            }
        })
    }
}

#[tokio::test(start_paused = true)]
async fn unrecoverable_concurrent_part_error_aborts_siblings_before_cancel() {
    let sim = Simulator::new();
    let bucket = sim.seed("concurrent-error");
    let transport = Arc::new(FailureGate {
        sim: sim.clone(),
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        barrier: tokio::sync::Barrier::new(2),
        active_at_cancel: Mutex::new(Vec::new()),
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
    let error = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        client.files().upload(
            &bucket,
            "failure",
            Bytes::from(vec![1; 10_000_001]),
            UploadOptions::default().with_concurrency(2),
        ),
    )
    .await
    .expect("failure did not terminate")
    .unwrap_err();
    assert_eq!(error.status(), Some(403));
    assert_eq!(transport.peak.load(Ordering::SeqCst), 2);
    assert_eq!(transport.active.load(Ordering::SeqCst), 0);
    assert_eq!(*transport.active_at_cancel.lock().unwrap(), vec![0]);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[derive(Debug)]
struct DropGate {
    sim: Simulator,
    active: AtomicUsize,
    started: tokio::sync::Notify,
    active_at_cancel: Mutex<Vec<usize>>,
    start_after: usize,
}
impl HttpTransport for DropGate {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let auth = request.uri().path().ends_with("b2_authorize_account");
        if request.uri().path().ends_with("b2_cancel_large_file") {
            self.active_at_cancel
                .lock()
                .unwrap()
                .push(self.active.load(Ordering::SeqCst));
        }
        Box::pin(async move {
            let response = self.sim.execute(request).await?;
            if !auth {
                return Ok(response);
            }
            let (parts, bytes) = response.into_parts();
            let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            value["apiInfo"]["storageApi"]["recommendedPartSize"] = serde_json::json!(5_000_000);
            Ok(Response::from_parts(parts, Bytes::from(value.to_string())))
        })
    }
    fn execute_upload(
        &self,
        _request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async move {
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            struct SlowCleanup<'a>(&'a AtomicUsize);
            impl Drop for SlowCleanup<'_> {
                fn drop(&mut self) {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            let _guard = SlowCleanup(&self.active);
            if active == self.start_after {
                self.started.notify_one();
            }
            std::future::pending().await
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropping_concurrent_upload_aborts_siblings_before_cancel() {
    let sim = Simulator::new();
    let bucket = sim.seed("concurrent-drop");
    let transport = Arc::new(DropGate {
        sim: sim.clone(),
        active: AtomicUsize::new(0),
        started: tokio::sync::Notify::new(),
        active_at_cancel: Mutex::new(Vec::new()),
        start_after: 2,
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
    let task = tokio::spawn(async move {
        client
            .files()
            .upload(
                &bucket,
                "drop",
                Bytes::from(vec![1; 10_000_001]),
                UploadOptions::default().with_concurrency(2),
            )
            .await
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        transport.started.notified(),
    )
    .await
    .expect("two parts did not start");
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while sim.calls().get("b2_cancel_large_file") != Some(&1) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("upload was not canceled");
    assert_eq!(transport.active.load(Ordering::SeqCst), 0);
    assert_eq!(*transport.active_at_cancel.lock().unwrap(), vec![0]);
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

struct CountingSource {
    known: bool,
    reads: Arc<AtomicUsize>,
    third_read: Arc<tokio::sync::Notify>,
}
impl b2_sdk::UploadBody for CountingSource {
    fn len(&self) -> Option<u64> {
        self.known.then_some(15_000_000)
    }
    fn replayable(&self) -> bool {
        false
    }
    fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
        let reads = self.reads.clone();
        let third = self.third_read.clone();
        Box::pin(async move {
            let stream = futures_util::stream::unfold(0, move |n| {
                let reads = reads.clone();
                let third = third.clone();
                async move {
                    if n == 3 {
                        return None;
                    }
                    reads.fetch_add(1, Ordering::SeqCst);
                    if n == 2 {
                        third.notify_one();
                    }
                    Some((Ok(Bytes::from(vec![n as u8; 5_000_000])), n + 1))
                }
            });
            Ok(Box::pin(stream) as RequestBody)
        })
    }
}

#[tokio::test]
async fn blocked_parts_apply_backpressure_to_known_and_unknown_sources() {
    for known in [true, false] {
        let sim = Simulator::new();
        let bucket = sim.seed(if known {
            "known-backpressure"
        } else {
            "unknown-backpressure"
        });
        let transport = Arc::new(DropGate {
            sim: sim.clone(),
            active: AtomicUsize::new(0),
            started: tokio::sync::Notify::new(),
            active_at_cancel: Mutex::new(Vec::new()),
            start_after: 1,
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
        let reads = Arc::new(AtomicUsize::new(0));
        let third = Arc::new(tokio::sync::Notify::new());
        let source = CountingSource {
            known,
            reads: reads.clone(),
            third_read: third.clone(),
        };
        let task = tokio::spawn(async move {
            client
                .files()
                .upload(
                    &bucket,
                    "backpressure",
                    source,
                    UploadOptions::default().with_concurrency(2),
                )
                .await
        });
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            transport.started.notified(),
        )
        .await
        .expect("first part did not start");
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), third.notified())
                .await
                .is_err(),
            "source read beyond the configured in-flight parts (known={known})"
        );
        assert_eq!(
            reads.load(Ordering::SeqCst),
            if known { 1 } else { 2 },
            "known={known}"
        );
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while sim.calls().get("b2_cancel_large_file") != Some(&1) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("drop did not cancel");
        assert_eq!(*transport.active_at_cancel.lock().unwrap(), vec![0]);
    }
}

#[derive(Debug)]
struct RetryGate {
    sim: Simulator,
    part1_attempts: AtomicUsize,
    active: AtomicUsize,
    peak: AtomicUsize,
    part2_started: tokio::sync::Notify,
    retry_started: tokio::sync::Notify,
}
impl HttpTransport for RetryGate {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let auth = request.uri().path().ends_with("b2_authorize_account");
        Box::pin(async move {
            let response = self.sim.execute(request).await?;
            if !auth {
                return Ok(response);
            }
            let (parts, bytes) = response.into_parts();
            let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            value["apiInfo"]["storageApi"]["recommendedPartSize"] = serde_json::json!(5_000_000);
            Ok(Response::from_parts(parts, Bytes::from(value.to_string())))
        })
    }
    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let number: u32 = request.headers()["x-bz-part-number"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        Box::pin(async move {
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(active, Ordering::SeqCst);
            let _guard = Active(&self.active);
            if number == 1 {
                let attempt = self.part1_attempts.fetch_add(1, Ordering::SeqCst);
                if attempt == 0 {
                    self.part2_started.notified().await;
                    return Ok(Response::builder()
                        .status(503)
                        .body(Bytes::from_static(
                            br#"{"code":"service_unavailable","message":"retry","status":503}"#,
                        ))
                        .unwrap());
                }
                self.retry_started.notify_one();
            } else if number == 2 {
                self.part2_started.notify_one();
                self.retry_started.notified().await;
            }
            self.sim.execute_upload(request).await
        })
    }
}

#[tokio::test]
async fn part_retry_stays_within_concurrency_bound_and_keeps_checksum() {
    let sim = Simulator::new();
    let bucket = sim.seed("concurrent-retry");
    let transport = Arc::new(RetryGate {
        sim: sim.clone(),
        part1_attempts: AtomicUsize::new(0),
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        part2_started: tokio::sync::Notify::new(),
        retry_started: tokio::sync::Notify::new(),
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
    let file = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        client.files().upload(
            &bucket,
            "retry",
            Bytes::from(vec![1; 10_000_001]),
            UploadOptions::default().with_concurrency(2),
        ),
    )
    .await
    .expect("retry did not complete")
    .unwrap();
    assert_eq!(
        file.whole_file_verification(),
        b2_sdk::UploadVerification::Verified
    );
    assert_eq!(transport.part1_attempts.load(Ordering::SeqCst), 2);
    assert_eq!(transport.peak.load(Ordering::SeqCst), 2);
    assert_eq!(sim.calls().get("b2_get_upload_part_url"), Some(&4));
    assert_eq!(sim.calls().get("b2_authorize_account"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[derive(Debug)]
struct RecordOrder {
    sim: Simulator,
    order: Mutex<Vec<u32>>,
}
impl HttpTransport for RecordOrder {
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
        self.order.lock().unwrap().push(
            request.headers()["x-bz-part-number"]
                .to_str()
                .unwrap()
                .parse()
                .unwrap(),
        );
        self.sim.execute_upload(request)
    }
}
#[tokio::test]
async fn concurrency_one_uses_sequential_part_request_order() {
    let sim = Simulator::new();
    let bucket = sim.seed("one-part-at-time");
    let transport = Arc::new(RecordOrder {
        sim,
        order: Mutex::new(Vec::new()),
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
    let file = client
        .files()
        .upload(
            &bucket,
            "ordered",
            Bytes::from(vec![7; 10_000_001]),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1),
        )
        .await
        .unwrap();
    assert_eq!(file.content_length, 10_000_001);
    assert_eq!(*transport.order.lock().unwrap(), vec![1, 2, 3]);
}

#[tokio::test]
async fn concurrent_and_sequential_uploads_store_original_bytes() {
    use sha1::Digest as _;
    let sim = Simulator::new();
    let bucket = sim.seed("compare-concurrency");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    for size in [5_000_001, 10_000_001] {
        let input: Vec<u8> = (0..size).map(|n| (n % 251) as u8).collect();
        let digest = b2_sdk::types::Sha1Digest(sha1::Sha1::digest(&input).into()).to_string();
        for concurrency in [1, 2, 4] {
            let file = client
                .files()
                .upload(
                    &bucket,
                    "object",
                    Bytes::copy_from_slice(&input),
                    UploadOptions::default()
                        .with_part_size(5_000_000)
                        .with_concurrency(concurrency),
                )
                .await
                .unwrap();
            assert_eq!(file.file_info.get("large_file_sha1"), Some(&digest));
            let mut reader = client
                .files()
                .download_by_id(
                    &file.file_id,
                    b2_sdk::files::download::DownloadOptions::default(),
                )
                .await
                .unwrap();
            let mut actual = Vec::new();
            use futures_util::StreamExt as _;
            while let Some(chunk) = reader.next().await {
                actual.extend_from_slice(&chunk.unwrap());
            }
            assert_eq!(actual, input, "size={size}, concurrency={concurrency}");
            assert_eq!(
                reader.verification(),
                b2_sdk::files::download::Verification::Verified
            );
        }
    }
}

#[test]
fn concurrent_upload_future_is_send_and_static() {
    fn assert_send_static<T: Send + 'static>(_: T) {}
    fn check(client: Client, bucket: b2_sdk::types::BucketId) {
        assert_send_static(async move {
            client
                .files()
                .upload(
                    &bucket,
                    "file",
                    Bytes::new(),
                    UploadOptions::default().with_concurrency(2),
                )
                .await
        });
    }
    let _ = check;
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(4))]
    #[test]
    fn randomized_concurrent_upload_preserves_input(extra in 1usize..4096, concurrency in 1usize..=4, seed in 0u8..=255) {
        use sha1::Digest as _;
        let runtime=tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async move {
            let sim=Simulator::new(); let bucket=sim.seed("property-concurrent");
            let client=Client::new("id","simulator-key",ClientOptions::new().with_transport(Arc::new(sim)).with_api_base("http://b2sim.invalid").with_danger_accept_any_host()).await.unwrap();
            let size=5_000_000+extra;
            let input:Vec<u8>=(0..size).map(|n| (n as u8).wrapping_add(seed)).collect();
            let expected=b2_sdk::types::Sha1Digest(sha1::Sha1::digest(&input).into()).to_string();
            let file=client.files().upload(&bucket,"property",Bytes::copy_from_slice(&input),UploadOptions::default().with_part_size(5_000_000).with_concurrency(concurrency)).await.unwrap();
            assert_eq!(file.file_info.get("large_file_sha1"),Some(&expected));
            let mut reader=client.files().download_by_id(&file.file_id,b2_sdk::files::download::DownloadOptions::default()).await.unwrap();
            let mut actual=Vec::new(); use futures_util::StreamExt as _;
            while let Some(chunk)=reader.next().await { actual.extend_from_slice(&chunk.unwrap()); }
            assert_eq!(actual,input);
        });
    }
}

#[derive(Debug)]
struct OnePartGate {
    inner: Simulator,
    active: AtomicUsize,
    started: tokio::sync::Notify,
}
impl HttpTransport for OnePartGate {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let auth = request.uri().path().ends_with("b2_authorize_account");
        Box::pin(async move {
            let response = self.inner.execute(request).await?;
            if !auth {
                return Ok(response);
            }
            let (parts, bytes) = response.into_parts();
            let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            value["apiInfo"]["storageApi"]["recommendedPartSize"] = serde_json::json!(5_000_000);
            Ok(Response::from_parts(parts, Bytes::from(value.to_string())))
        })
    }
    fn execute_upload(
        &self,
        _request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async move {
            self.active.fetch_add(1, Ordering::SeqCst);
            let _guard = Active(&self.active);
            self.started.notify_one();
            std::future::pending().await
        })
    }
}
#[tokio::test]
async fn unknown_concurrency_one_buffers_at_most_one_lookahead_slab() {
    let sim = Simulator::new();
    let bucket = sim.seed("one-lookahead");
    let gate = Arc::new(OnePartGate {
        inner: sim.clone(),
        active: AtomicUsize::new(0),
        started: tokio::sync::Notify::new(),
    });
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(gate.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let third = Arc::new(tokio::sync::Notify::new());
    let source = CountingSource {
        known: false,
        reads: reads.clone(),
        third_read: third.clone(),
    };
    let task = tokio::spawn(async move {
        client
            .files()
            .upload(
                &bucket,
                "stream",
                source,
                UploadOptions::default().with_concurrency(1),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), gate.started.notified())
        .await
        .expect("first part did not start");
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), third.notified())
            .await
            .is_err(),
        "source read beyond its one lookahead slab"
    );
    assert_eq!(
        reads.load(Ordering::SeqCst),
        2,
        "one slab and one lookahead"
    );
    task.abort();
    let _ = task.await;
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while sim.calls().get("b2_cancel_large_file") != Some(&1) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("drop did not cancel");
    assert_eq!(gate.active.load(Ordering::SeqCst), 0);
}

#[test]
fn concurrency_plan_names_existing_backpressure_regressions() {
    let plan = include_str!("../docs/exec-plans/active/large-concurrent-parts/plan.md");
    assert!(!plan.contains("concurrency_peak_buffered_bytes_bounded"));
    assert!(plan.contains("blocked_parts_apply_backpressure_to_known_and_unknown_sources"));
    assert!(plan.contains("unknown_concurrency_one_buffers_at_most_one_lookahead_slab"));
}
