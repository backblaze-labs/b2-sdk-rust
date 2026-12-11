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
            .with_transport(Arc::new(MalformedStart {
                simulator: sim.clone(),
                cancellation,
                cancel_reply,
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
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
    let (sim, bucket, client) = malformed_start_client(cancel_reply, cancellation.clone()).await;
    let files = client.files();
    let part_size = 5_000_000;
    let mut options = UploadOptions::default().with_part_size(part_size);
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
                options = options.with_cancellation(token.clone());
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
    let (error, listing) = run_malformed_start(StartPath::Stream, CancelReply::Success, None).await;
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
    assert_orphan_after_failed_cancel(StartPath::KnownLength, CancelReply::Rejected, None).await;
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
            .with_part_size(5_000_000)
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

#[tokio::test(start_paused = true)]
async fn successful_background_cancel_completes_cleanup_tracker() {
    let sim = Simulator::new();
    let bucket = sim.seed("background-cancel-success");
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
    let start = client
        .files()
        .start_large_file(
            &bucket,
            "background-cancel-success",
            &UploadOptions::default(),
        )
        .await
        .unwrap();

    let tracker = crate::files::upload::CleanupTracker::default();
    drop(super::CancelOnDrop {
        client,
        id: Some(start.file_id),
        runtime: Some(tokio::runtime::Handle::current()),
        tasks: None,
        cleanup_tracker: Some(tracker.clone()),
    });

    assert!(
        !tokio::time::timeout(Duration::from_secs(1), tracker.wait())
            .await
            .expect("successful background cleanup should complete"),
    );
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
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
                tokio::time::sleep(Duration::from_secs(if attempt == 4 { 31 } else { 30 })).await;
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
            .with_transport(transport.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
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

#[derive(Debug)]
struct RedirectStart {
    simulator: Simulator,
    destination: crate::types::BucketId,
    name: &'static str,
}

impl HttpTransport for RedirectStart {
    fn execute(
        &self,
        mut request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        if request.uri().path().ends_with("/b2_start_large_file") {
            let mut body: Value = serde_json::from_slice(request.body()).unwrap();
            body["bucketId"] = json!(self.destination);
            body["fileName"] = json!(self.name);
            *request.body_mut() = Bytes::from(body.to_string());
        }
        self.simulator.execute(request)
    }

    fn execute_upload(
        &self,
        request: Request<crate::transport::RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        self.simulator.execute_upload(request)
    }
}

#[tokio::test]
async fn multipart_start_rejects_wrong_destination() {
    for (wrong_bucket, target_name) in [(true, "intended"), (false, "other-name")] {
        let sim = Simulator::new();
        let bucket = sim.seed("intended-bucket");
        let destination = if wrong_bucket {
            sim.seed("other-bucket")
        } else {
            bucket.clone()
        };
        let client = Client::new(
            "id",
            "simulator-key",
            ClientOptions::new()
                .with_transport(Arc::new(RedirectStart {
                    simulator: sim.clone(),
                    destination,
                    name: target_name,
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
                "intended",
                Bytes::from(vec![1; 5_000_001]),
                UploadOptions::default().with_part_size(5_000_000),
            )
            .await;

        let calls = sim.calls();
        assert_eq!(calls.get("b2_start_large_file"), Some(&1));
        assert_eq!(
            calls.get("b2_finish_large_file"),
            None,
            "must not finish the mismatched start (wrong bucket: {wrong_bucket})"
        );
        assert_eq!(calls.get("b2_get_upload_part_url"), None);
        assert_eq!(calls.get("b2_upload_part"), None);
        assert_eq!(calls.get("b2_cancel_large_file"), None);
        let error = result.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Serialization);
        assert!(error.to_string().contains("destination"));
        assert_eq!(error.orphaned_file_id(), None);
    }
}

#[tokio::test]
async fn orphaned_id_can_be_cancelled_by_the_caller() {
    use futures_util::TryStreamExt;
    let (sim, bucket, client) = malformed_start_client(CancelReply::Rejected, None).await;
    let error = client
        .files()
        .upload(
            &bucket,
            "orphan",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default().with_part_size(5_000_000),
        )
        .await
        .unwrap_err();
    let id = error
        .orphaned_file_id()
        .expect("failed cleanup exposes the file id");
    assert!(client.files().cancel_large_file(id).await.is_err());
    client.files().cancel_large_file(id).await.unwrap();
    let unfinished: Vec<_> = client
        .files()
        .list_unfinished_large_files(&bucket, None)
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert!(unfinished.is_empty());
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&3));
}
