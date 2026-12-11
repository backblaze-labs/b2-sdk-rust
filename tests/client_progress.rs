#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]

use b2_sdk::files::download::DownloadOptions;
use b2_sdk::transport::Simulator;
use b2_sdk::{Client, ClientOptions, UploadOptions, UploadStream};
use bytes::Bytes;
use futures_util::StreamExt;
use std::sync::{Arc, Mutex};

async fn setup() -> (Client, b2_sdk::types::BucketId) {
    let sim = Simulator::new();
    let bucket = sim.seed("progress-test");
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
    (client, bucket)
}

#[tokio::test]
async fn known_and_unknown_upload_totals_and_terminal_bytes() {
    let (client, bucket) = setup().await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let output = calls.clone();
    client
        .files()
        .upload(
            &bucket,
            "known",
            Bytes::from_static(b"abc"),
            UploadOptions::default()
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await
        .unwrap();
    let values = calls.lock().unwrap().clone();
    assert_eq!(values.last(), Some(&(3, Some(3))));
    assert!(values.windows(2).all(|pair| pair[0].0 <= pair[1].0));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let output = calls.clone();
    let source = UploadStream::new(futures_util::stream::iter(vec![Ok(Bytes::from_static(
        b"abc",
    ))]));
    client
        .files()
        .upload(
            &bucket,
            "unknown",
            source,
            UploadOptions::default()
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await
        .unwrap();
    let values = calls.lock().unwrap().clone();
    assert_eq!(values.last(), Some(&(3, None)));
}

#[tokio::test]
async fn download_progress_reports_clipped_range_and_terminal_bytes() {
    let (client, bucket) = setup().await;
    let file = client
        .files()
        .upload(
            &bucket,
            "object",
            Bytes::from_static(b"hello"),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let output = calls.clone();
    let mut reader = client
        .files()
        .download_by_id(
            &file.file_id,
            DownloadOptions::default()
                .with_range(2, 20)
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await
        .unwrap();
    let mut data = Vec::new();
    while let Some(chunk) = reader.next().await {
        data.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(data, b"llo");
    let values = calls.lock().unwrap().clone();
    assert_eq!(values.last(), Some(&(3, Some(3))));
    assert!(values.windows(2).all(|pair| pair[0].0 <= pair[1].0));
}

#[tokio::test]
async fn parallel_download_reports_only_emitted_bytes() {
    use b2_sdk::files::parallel::{ParallelDownloadOptions, ParallelDownloadTarget};
    let (client, bucket) = setup().await;
    let file = client
        .files()
        .upload(
            &bucket,
            "parallel",
            Bytes::from(vec![4; 32_001]),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let output = calls.clone();
    let mut stream = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Id(file.file_id.clone()),
            ParallelDownloadOptions::default()
                .with_chunk_size(4_000)
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await
        .unwrap();
    let mut bytes = 0;
    while let Some(chunk) = stream.next().await {
        bytes += chunk.unwrap().len();
    }
    assert_eq!(bytes, 32_001);
    assert_eq!(calls.lock().unwrap().last(), Some(&(32_001, Some(32_001))));
}

#[tokio::test]
async fn async_read_small_buffers_count_bytes_once() {
    use tokio::io::AsyncReadExt;
    let (client, bucket) = setup().await;
    let file = client
        .files()
        .upload(
            &bucket,
            "read",
            Bytes::from(vec![6; 65_537]),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let output = calls.clone();
    let mut reader = client
        .files()
        .download_by_id(
            &file.file_id,
            DownloadOptions::default()
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await
        .unwrap();
    let mut buffer = [0u8; 1024];
    let mut count = 0usize;
    loop {
        let n = reader.read(&mut buffer).await.unwrap();
        if n == 0 {
            break;
        }
        count += n;
    }
    assert_eq!(count, 65_537);
    let values = calls.lock().unwrap();
    assert_eq!(values.last(), Some(&(65_537, Some(65_537))));
    assert!(values.iter().all(|(done, _)| *done <= 65_537));
}

#[tokio::test]
async fn terminal_progress_is_emitted_for_pre_response_errors() {
    let (client, _) = setup().await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let output = calls.clone();
    let id = b2_sdk::types::FileId::new("missing-id").unwrap();
    let result = client
        .files()
        .download_by_id(
            &id,
            DownloadOptions::default()
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await;
    assert!(result.is_err());
    assert_eq!(*calls.lock().unwrap(), [(0, None)]);
}

#[tokio::test]
async fn empty_unknown_stream_emits_only_one_terminal() {
    let (client, bucket) = setup().await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let output = calls.clone();
    let source = UploadStream::new(futures_util::stream::empty());
    client
        .files()
        .upload(
            &bucket,
            "empty",
            source,
            UploadOptions::default()
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await
        .unwrap();
    assert_eq!(*calls.lock().unwrap(), [(0, None)]);
}

#[tokio::test]
async fn panicking_progress_callback_does_not_fail_upload() {
    let (client, bucket) = setup().await;
    let file = client
        .files()
        .upload(
            &bucket,
            "panic",
            Bytes::from_static(b"abc"),
            UploadOptions::default().with_progress(|_, _| panic!("synthetic callback panic")),
        )
        .await
        .unwrap();
    assert_eq!(file.content_length, 3);
}

#[tokio::test(start_paused = true)]
async fn multipart_retry_does_not_double_count_consumed_bytes() {
    use b2_sdk::transport::{BoxFuture, HttpTransport, RequestBody, TransportError};
    use http::{Request, Response, StatusCode};
    use std::sync::atomic::{AtomicBool, Ordering};
    #[derive(Debug)]
    struct RetryAfterRead {
        sim: Simulator,
        failed: AtomicBool,
    }
    impl HttpTransport for RetryAfterRead {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.sim.execute(req)
        }
        fn execute_upload(
            &self,
            req: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            if req.uri().path().starts_with("/upload/part/")
                && !self.failed.swap(true, Ordering::AcqRel)
            {
                return Box::pin(async move {
                    let mut body = req.into_body();
                    while let Some(chunk) = body.next().await {
                        chunk.map_err(|_| TransportError::new("synthetic body error"))?;
                    }
                    Ok(Response::builder()
                        .status(StatusCode::SERVICE_UNAVAILABLE)
                        .body(Bytes::from_static(
                            br#"{"status":503,"code":"service_unavailable","message":"retry"}"#,
                        ))
                        .unwrap())
                });
            }
            self.sim.execute_upload(req)
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("progress-retry");
    let transport = Arc::new(RetryAfterRead {
        sim,
        failed: AtomicBool::new(false),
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
    let calls = Arc::new(Mutex::new(Vec::new()));
    let output = calls.clone();
    client
        .files()
        .upload(
            &bucket,
            "large",
            Bytes::from(vec![7; 5_000_001]),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await
        .unwrap();
    assert!(transport.failed.load(Ordering::Acquire));
    let values = calls.lock().unwrap();
    assert_eq!(values.last(), Some(&(5_000_001, Some(5_000_001))));
    assert!(values.iter().all(|(done, _)| *done <= 5_000_001));
    assert!(values.windows(2).all(|pair| pair[0].0 <= pair[1].0));
}

#[tokio::test]
async fn slow_callback_does_not_block_upload_io() {
    use b2_sdk::transport::{BoxFuture, HttpTransport, RequestBody, TransportError};
    use http::{Request, Response};
    use std::sync::atomic::{AtomicBool, Ordering};
    #[derive(Debug)]
    struct Signal {
        sim: Simulator,
        completed: Arc<tokio::sync::Notify>,
    }
    impl HttpTransport for Signal {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.sim.execute(req)
        }
        fn execute_upload(
            &self,
            req: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async move {
                let result = self.sim.execute_upload(req).await;
                self.completed.notify_one();
                result
            })
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("progress-slow");
    let completed = Arc::new(tokio::sync::Notify::new());
    let transport = Arc::new(Signal {
        sim,
        completed: completed.clone(),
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
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let started = Mutex::new(Some(started_tx));
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let release = Mutex::new(release_rx);
    let blocked = AtomicBool::new(false);
    let task = tokio::spawn(async move {
        client
            .files()
            .upload(
                &bucket,
                "slow",
                Bytes::from_static(b"abc"),
                UploadOptions::default().with_progress(move |_, _| {
                    if !blocked.swap(true, Ordering::AcqRel) {
                        if let Some(tx) = started.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let _ = release.lock().unwrap().recv();
                    }
                }),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), started_rx)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), completed.notified())
        .await
        .unwrap();
    assert!(
        !task.is_finished(),
        "transfer result must wait for terminal callback"
    );
    release_tx.send(()).unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .is_ok()
    );
}

#[tokio::test]
async fn concurrent_parts_deliver_serial_monotonic_progress() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (client, bucket) = setup().await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let output = calls.clone();
    let active = Arc::new(AtomicBool::new(false));
    let overlap = Arc::new(AtomicBool::new(false));
    let a = active.clone();
    let o = overlap.clone();
    client
        .files()
        .upload(
            &bucket,
            "concurrent",
            Bytes::from(vec![1; 15_000_001]),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(4)
                .with_progress(move |done, total| {
                    if a.swap(true, Ordering::AcqRel) {
                        o.store(true, Ordering::Release);
                    }
                    output.lock().unwrap().push((done, total));
                    a.store(false, Ordering::Release);
                }),
        )
        .await
        .unwrap();
    assert!(!overlap.load(Ordering::Acquire));
    let values = calls.lock().unwrap();
    assert_eq!(values.last(), Some(&(15_000_001, Some(15_000_001))));
    assert!(values.windows(2).all(|pair| pair[0].0 <= pair[1].0));
}

#[tokio::test]
async fn cancelling_upload_eventually_emits_terminal_progress() {
    use b2_sdk::transport::{BoxFuture, HttpTransport, RequestBody, TransportError};
    use http::{Request, Response};
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug)]
    struct Stall {
        sim: Simulator,
        polled: Arc<tokio::sync::Notify>,
    }
    impl HttpTransport for Stall {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.sim.execute(req)
        }
        fn execute_upload(
            &self,
            req: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async move {
                let mut body = req.into_body();
                let _ = body.next().await;
                self.polled.notify_one();
                std::future::pending().await
            })
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("progress-cancel");
    let polled = Arc::new(tokio::sync::Notify::new());
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(Stall {
                sim,
                polled: polled.clone(),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let notify = Arc::new(tokio::sync::Notify::new());
    let count_callback = count.clone();
    let notify_callback = notify.clone();
    let task = tokio::spawn(async move {
        client
            .files()
            .upload(
                &bucket,
                "cancel",
                Bytes::from_static(b"abc"),
                UploadOptions::default().with_progress(move |_, _| {
                    count_callback.fetch_add(1, Ordering::AcqRel);
                    notify_callback.notify_one();
                }),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), polled.notified())
        .await
        .unwrap();
    while count.load(Ordering::Acquire) == 0 {
        tokio::time::timeout(std::time::Duration::from_secs(2), notify.notified())
            .await
            .unwrap();
    }
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    while count.load(Ordering::Acquire) < 2 {
        tokio::time::timeout(std::time::Duration::from_secs(2), notify.notified())
            .await
            .unwrap();
    }
    assert_eq!(count.load(Ordering::Acquire), 2);
}

#[tokio::test]
async fn trailing_sha1_bytes_do_not_count_as_progress() {
    use b2_sdk::UploadBody;
    use b2_sdk::transport::{BoxFuture, RequestBody};
    struct KnownWithoutDigest;
    impl UploadBody for KnownWithoutDigest {
        fn len(&self) -> Option<u64> {
            Some(3)
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            Box::pin(async {
                Ok(Box::pin(futures_util::stream::once(async {
                    Ok(Bytes::from_static(b"abc"))
                })) as RequestBody)
            })
        }
    }
    let (client, bucket) = setup().await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let output = calls.clone();
    client
        .files()
        .upload(
            &bucket,
            "trailer",
            KnownWithoutDigest,
            UploadOptions::default()
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await
        .unwrap();
    let values = calls.lock().unwrap();
    assert_eq!(values.last(), Some(&(3, Some(3))));
    assert!(values.iter().all(|(done, _)| *done <= 3));
}

#[tokio::test]
async fn progress_callback_can_reenter_client() {
    use b2_sdk::buckets::BucketFilter;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (client, bucket) = setup().await;
    let callback_client = client.clone();
    let runtime = tokio::runtime::Handle::current();
    let count = Arc::new(AtomicUsize::new(0));
    let count_callback = count.clone();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        client.files().upload(
            &bucket,
            "reenter",
            Bytes::from_static(b"abc"),
            UploadOptions::default().with_progress(move |_, _| {
                let result =
                    runtime.block_on(callback_client.buckets().list(&BucketFilter::default()));
                if result.is_ok() {
                    count_callback.fetch_add(1, Ordering::AcqRel);
                }
            }),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(count.load(Ordering::Acquire) > 0);
}

#[tokio::test]
async fn upload_validation_error_waits_for_terminal_progress() {
    let (client, bucket) = setup().await;
    let values = Arc::new(Mutex::new(Vec::new()));
    let output = values.clone();
    let result = client
        .files()
        .upload(
            &bucket,
            "invalid",
            Bytes::from_static(b"abc"),
            UploadOptions::default()
                .with_concurrency(0)
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await;
    assert!(result.is_err());
    assert_eq!(*values.lock().unwrap(), [(0, Some(3))]);
}

#[tokio::test]
async fn range_progress_covers_zero_beyond_eof_and_open_ended() {
    let sim = Simulator::new();
    let bucket = sim.seed("progress-ranges");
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
    let file = client
        .files()
        .upload(
            &bucket,
            "object",
            Bytes::from_static(b"hello"),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    for (offset, length, expected, no_request) in [
        (0, 0, (0, Some(0)), true),
        (100, 5, (0, Some(0)), false),
        (2, -1, (3, Some(3)), false),
    ] {
        let before = sim.calls();
        let events = Arc::new(Mutex::new(Vec::new()));
        let output = events.clone();
        let mut reader = client
            .files()
            .download_by_id(
                &file.file_id,
                DownloadOptions::default()
                    .with_range(offset, length)
                    .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
            )
            .await
            .unwrap();
        while let Some(chunk) = reader.next().await {
            chunk.unwrap();
        }
        assert_eq!(events.lock().unwrap().last(), Some(&expected));
        if no_request {
            assert_eq!(sim.calls(), before);
        }
    }
}

#[tokio::test]
async fn progress_is_optional_and_unset_by_default() {
    let (client, bucket) = setup().await;
    let file = client
        .files()
        .upload(
            &bucket,
            "no-progress",
            Bytes::from_static(b"abc"),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    let mut reader = client
        .files()
        .download_by_id(&file.file_id, DownloadOptions::default())
        .await
        .unwrap();
    let mut data = Vec::new();
    while let Some(chunk) = reader.next().await {
        data.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(data, b"abc");
}

#[tokio::test]
async fn known_empty_upload_emits_one_terminal_callback() {
    let (client, bucket) = setup().await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let output = events.clone();
    client
        .files()
        .upload(
            &bucket,
            "empty-known",
            Bytes::new(),
            UploadOptions::default()
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await
        .unwrap();
    assert_eq!(*events.lock().unwrap(), [(0, Some(0))]);
}

#[tokio::test]
async fn download_missing_length_reports_terminal_error() {
    use b2_sdk::transport::{BoxFuture, HttpTransport, ResponseBody, TransportError};
    use http::{Request, Response};
    #[derive(Debug)]
    struct MissingLength(Simulator);
    impl HttpTransport for MissingLength {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.0.execute(req)
        }
        fn execute_stream(
            &self,
            _req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            Box::pin(async {
                let body: ResponseBody = Box::pin(futures_util::stream::once(async {
                    Ok(Bytes::from_static(b"abc"))
                }));
                Ok(Response::new(body))
            })
        }
    }
    let sim = Simulator::new();
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(MissingLength(sim)))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let output = events.clone();
    let result = client
        .files()
        .download_by_id(
            &b2_sdk::types::FileId::new("id").unwrap(),
            DownloadOptions::default()
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await;
    assert!(matches!(result, Err(ref error) if error.kind() == b2_sdk::ErrorKind::StreamIo));
    assert_eq!(*events.lock().unwrap(), [(0, None)]);
}

#[tokio::test]
async fn parallel_pre_response_error_emits_unknown_terminal() {
    use b2_sdk::files::parallel::{ParallelDownloadOptions, ParallelDownloadTarget};
    let (client, _) = setup().await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let output = events.clone();
    let result = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Id(b2_sdk::types::FileId::new("missing").unwrap()),
            ParallelDownloadOptions::default()
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await;
    assert!(result.is_err());
    assert_eq!(*events.lock().unwrap(), [(0, None)]);
}

#[tokio::test]
async fn whole_object_download_reports_content_length_total() {
    let (client, bucket) = setup().await;
    let file = client
        .files()
        .upload(
            &bucket,
            "whole",
            Bytes::from_static(b"hello"),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let output = events.clone();
    let mut reader = client
        .files()
        .download_by_id(
            &file.file_id,
            DownloadOptions::default()
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await
        .unwrap();
    let mut data = Vec::new();
    while let Some(chunk) = reader.next().await {
        data.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(data, b"hello");
    assert_eq!(events.lock().unwrap().last(), Some(&(5, Some(5))));
}

#[tokio::test(start_paused = true)]
async fn single_upload_retry_does_not_double_count_consumed_bytes() {
    use b2_sdk::transport::{BoxFuture, HttpTransport, RequestBody, TransportError};
    use http::{Request, Response, StatusCode};
    use std::sync::atomic::{AtomicBool, Ordering};
    #[derive(Debug)]
    struct RetryAfterRead {
        sim: Simulator,
        failed: AtomicBool,
    }
    impl HttpTransport for RetryAfterRead {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.sim.execute(req)
        }
        fn execute_upload(
            &self,
            req: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            if !self.failed.swap(true, Ordering::AcqRel) {
                return Box::pin(async move {
                    let mut body = req.into_body();
                    while let Some(chunk) = body.next().await {
                        chunk.map_err(|_| TransportError::new("synthetic body error"))?;
                    }
                    Ok(Response::builder()
                        .status(StatusCode::SERVICE_UNAVAILABLE)
                        .body(Bytes::from_static(
                            br#"{"status":503,"code":"service_unavailable","message":"retry"}"#,
                        ))
                        .unwrap())
                });
            }
            self.sim.execute_upload(req)
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("progress-single-retry");
    let transport = Arc::new(RetryAfterRead {
        sim,
        failed: AtomicBool::new(false),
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
    let events = Arc::new(Mutex::new(Vec::new()));
    let output = events.clone();
    client
        .files()
        .upload(
            &bucket,
            "retry",
            Bytes::from_static(b"abc"),
            UploadOptions::default()
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await
        .unwrap();
    assert!(transport.failed.load(Ordering::Acquire));
    let values = events.lock().unwrap();
    assert_eq!(values.last(), Some(&(3, Some(3))));
    assert!(values.iter().all(|(done, _)| *done <= 3));
}

#[test]
fn file_upload_progress_does_not_hold_tokio_blocking_pool() {
    use b2_sdk::files::upload::UploadFile;
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), b"file payload").unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let (client, bucket) = setup().await;
        let source = UploadFile::open(file.path()).await.unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let output = events.clone();
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            client.files().upload(
                &bucket,
                "file",
                source,
                UploadOptions::default()
                    .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
            ),
        )
        .await
        .expect("file read must not be starved by progress owner")
        .unwrap();
        assert_eq!(events.lock().unwrap().last(), Some(&(12, Some(12))));
    });
}

#[tokio::test]
async fn checksum_error_waits_for_terminal_progress_before_returning() {
    use b2_sdk::transport::{BoxFuture, HttpTransport, ResponseBody, TransportError};
    use http::{Request, Response};
    #[derive(Debug)]
    struct BadChecksum(Simulator);
    impl HttpTransport for BadChecksum {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.0.execute(req)
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            let is_download = req.uri().path().ends_with("b2_download_file_by_id");
            Box::pin(async move {
                let mut response = self.0.execute_stream(req).await?;
                if is_download {
                    response.headers_mut().insert(
                        "x-bz-content-sha1",
                        http::HeaderValue::from_static("0000000000000000000000000000000000000000"),
                    );
                }
                Ok(response)
            })
        }
        fn execute_upload(
            &self,
            req: Request<b2_sdk::transport::RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.0.execute_upload(req)
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("progress-checksum");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(BadChecksum(sim)))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let file = client
        .files()
        .upload(
            &bucket,
            "bad-sha1",
            Bytes::from_static(b"abc"),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let entered_tx = Mutex::new(Some(entered_tx));
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let mut reader = client
        .files()
        .download_by_id(
            &file.file_id,
            DownloadOptions::default().with_progress(move |_, _| {
                if let Some(sender) = entered_tx.lock().unwrap().take() {
                    let _ = sender.send(());
                    release_rx.lock().unwrap().recv().unwrap();
                }
            }),
        )
        .await
        .unwrap();
    let mut completion = tokio::spawn(async move { reader.next().await });
    tokio::time::timeout(std::time::Duration::from_secs(2), entered_rx)
        .await
        .unwrap()
        .unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut completion)
            .await
            .is_err(),
        "checksum error escaped before progress callback completed"
    );
    release_tx.send(()).unwrap();
    let error = tokio::time::timeout(std::time::Duration::from_secs(2), completion)
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
}
