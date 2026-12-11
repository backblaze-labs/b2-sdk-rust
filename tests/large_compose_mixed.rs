#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]

use b2_sdk::files::compose::{ComposeOptions, ComposePart};
use b2_sdk::transport::Simulator;
use b2_sdk::{Client, ClientOptions, ErrorKind};
use std::sync::Arc;

#[tokio::test]
async fn compose_rejects_invalid_layout_before_any_write() {
    let sim = Simulator::new();
    let bucket = sim.seed("compose-layout");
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
    let calls = sim.calls();
    let part = || ComposePart::upload(Box::new(std::io::Cursor::new(vec![1u8])), 1);
    let error = client
        .files()
        .compose(&bucket, "out", vec![part()], ComposeOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidConfig);
    assert_eq!(sim.calls(), calls);
    let error = client
        .files()
        .compose(
            &bucket,
            "out",
            vec![part(), part()],
            ComposeOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidConfig);
    assert!(error.to_string().contains("part 1"));
    assert_eq!(sim.calls(), calls);
}

#[tokio::test]
async fn compose_copies_and_uploads_in_order() {
    use b2_sdk::files::copy::CopyRange;
    use futures_util::StreamExt;
    let sim = Simulator::new();
    let bucket = sim.seed("compose-mixed");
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
    let source = vec![42u8; 5_000_000];
    let src = client
        .files()
        .upload(
            &bucket,
            "src",
            bytes::Bytes::from(source.clone()),
            b2_sdk::UploadOptions::default(),
        )
        .await
        .unwrap();
    let parts = vec![
        ComposePart::copy(
            src.file_id.clone(),
            Some(CopyRange::new(0, 4_999_999).unwrap()),
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(b"end".to_vec())), 3),
    ];
    let result = client
        .files()
        .compose(&bucket, "out", parts, ComposeOptions::default())
        .await
        .unwrap();
    let mut stream = client
        .files()
        .download_by_id(
            &result.file_id,
            b2_sdk::files::download::DownloadOptions::default(),
        )
        .await
        .unwrap();
    let mut actual = Vec::new();
    while let Some(chunk) = stream.next().await {
        actual.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(actual.len(), 5_000_003);
    assert_eq!(&actual[..5_000_000], &source);
    assert_eq!(&actual[5_000_000..], b"end");
    assert_eq!(sim.calls().get("b2_copy_part"), Some(&1));
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[derive(Debug)]
struct StallComposeUpload {
    sim: Simulator,
    started: Arc<tokio::sync::Notify>,
}
impl b2_sdk::transport::HttpTransport for StallComposeUpload {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        b2_sdk::transport::HttpTransport::execute(&self.sim, request)
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        if request.uri().path().contains("/upload/part/") {
            self.started.notify_one();
            Box::pin(std::future::pending())
        } else {
            b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request)
        }
    }
}

#[tokio::test]
async fn compose_cancels_after_caller_cancel() {
    use b2_sdk::files::compose::ComposeCancellation;
    let sim = Simulator::new();
    let bucket = sim.seed("compose-cancel");
    let started = Arc::new(tokio::sync::Notify::new());
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(StallComposeUpload {
                sim: sim.clone(),
                started: started.clone(),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let parts = vec![
        ComposePart::upload(
            Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
            5_000_000,
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let token = ComposeCancellation::new();
    let options = ComposeOptions::default().with_cancellation(token.clone());
    let job =
        tokio::spawn(async move { client.files().compose(&bucket, "out", parts, options).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    token.cancel();
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Cancelled);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[tokio::test]
async fn compose_sends_caller_file_info_on_start() {
    let sim = Simulator::new();
    let bucket = sim.seed("compose-info");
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
    let parts = vec![
        ComposePart::upload(
            Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
            5_000_000,
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let checksum =
        b2_sdk::types::Sha1Digest::from_hex("0123456789012345678901234567890123456789").unwrap();
    let options = ComposeOptions::default()
        .with_content_type("application/test")
        .with_whole_file_sha1(checksum)
        .with_last_modified_millis(1234);
    let file = client
        .files()
        .compose(&bucket, "out", parts, options)
        .await
        .unwrap();
    assert_eq!(file.content_type, "application/test");
    assert_eq!(
        file.file_info.get("large_file_sha1").map(String::as_str),
        Some("0123456789012345678901234567890123456789")
    );
    assert_eq!(
        file.file_info
            .get("src_last_modified_millis")
            .map(String::as_str),
        Some("1234")
    );
}

#[tokio::test]
async fn compose_cancels_started_file_if_source_is_short() {
    let sim = Simulator::new();
    let bucket = sim.seed("compose-short");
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
    let parts = vec![
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![1; 16])), 5_000_000),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let error = client
        .files()
        .compose(&bucket, "out", parts, ComposeOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StreamIo);
    assert!(error.to_string().contains("shorter"));
    assert!(error.orphaned_file_id().is_none());
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[tokio::test]
async fn compose_reports_cleanup_failure_without_masking_original() {
    use b2_sdk::transport::ScriptedFailure;
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_cancel_large_file",
        1,
        400,
        "bad_request",
        "cancel refused",
    )]);
    let bucket = sim.seed("compose-cleanup-error");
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
    let parts = vec![
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![1; 16])), 5_000_000),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let error = client
        .files()
        .compose(&bucket, "out", parts, ComposeOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StreamIo);
    assert!(error.to_string().contains("shorter"));
    assert!(error.to_string().contains("cleanup"));
    assert!(
        error.to_string().contains("HTTP 400 bad_request"),
        "cleanup cause missing: {error}"
    );
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_compose_orphan_id(&client, &bucket, &error).await;
}

async fn assert_compose_orphan_id(
    client: &Client,
    bucket: &b2_sdk::types::BucketId,
    error: &b2_sdk::Error,
) {
    let response = client
        .post_json(
            "b2_list_unfinished_large_files",
            bytes::Bytes::from(serde_json::json!({"bucketId": bucket}).to_string()),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    let files = page["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["fileName"], "out");
    let id = files[0]["fileId"].as_str().expect("unfinished file ID");
    assert_eq!(
        error.orphaned_file_id().map(b2_sdk::types::FileId::as_str),
        Some(id),
        "compose error must identify the unfinished upload",
    );
}

#[derive(Debug)]
struct StallFirstCancel {
    sim: Simulator,
    started: Arc<tokio::sync::Notify>,
    seen: std::sync::atomic::AtomicBool,
}
impl b2_sdk::transport::HttpTransport for StallFirstCancel {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        if request.uri().path().ends_with("b2_cancel_large_file")
            && !self.seen.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            self.started.notify_one();
            Box::pin(std::future::pending())
        } else {
            b2_sdk::transport::HttpTransport::execute(&self.sim, request)
        }
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request)
    }
}

#[tokio::test]
async fn compose_drop_during_explicit_cleanup_retries_best_effort() {
    let sim = Simulator::new();
    let bucket = sim.seed("compose-drop-cleanup");
    let started = Arc::new(tokio::sync::Notify::new());
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(StallFirstCancel {
                sim: sim.clone(),
                started: started.clone(),
                seen: std::sync::atomic::AtomicBool::new(false),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let parts = vec![
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![1])), 5_000_000),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let job = tokio::spawn(async move {
        client
            .files()
            .compose(&bucket, "out", parts, ComposeOptions::default())
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    job.abort();
    assert!(job.await.unwrap_err().is_cancelled());
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if sim.calls().get("b2_cancel_large_file") == Some(&1) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("drop did not retry cleanup");
}

#[tokio::test]
async fn compose_renews_failed_part_url_and_reuses_it() {
    use b2_sdk::transport::ScriptedFailure;
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_upload_part",
        1,
        503,
        "service_unavailable",
        "retry",
    )]);
    let bucket = sim.seed("compose-retry");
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
    let parts = vec![
        ComposePart::upload(
            Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
            5_000_000,
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    client
        .files()
        .compose(&bucket, "out", parts, ComposeOptions::default())
        .await
        .unwrap();
    assert_eq!(sim.calls().get("b2_get_upload_part_url"), Some(&2));
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&3));
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[tokio::test]
async fn compose_layout_boundaries_are_checked_without_requests() {
    use b2_sdk::files::copy::CopyRange;
    use b2_sdk::types::FileId;
    let sim = Simulator::new();
    let bucket = sim.seed("compose-bounds");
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
    let src = FileId::new("source").unwrap();
    let mk = |len| ComposePart::upload(Box::new(std::io::Cursor::new(Vec::<u8>::new())), len);
    let cases = vec![
        vec![mk(5_000_000), mk(0)],
        vec![mk(4_999_999), mk(1)],
        vec![mk(5_000_000_001), mk(1)],
        vec![ComposePart::copy(src.clone(), None), mk(1)],
        vec![
            ComposePart::copy(
                src.clone(),
                Some(CopyRange::new(0, i64::MAX as u64 + 1).unwrap()),
            ),
            mk(1),
        ],
    ];
    for parts in cases {
        let err = client
            .files()
            .compose(&bucket, "out", parts, ComposeOptions::default())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidConfig);
    }
    let many = (0..10_001).map(|_| mk(5_000_000)).collect();
    assert_eq!(
        client
            .files()
            .compose(&bucket, "out", many, ComposeOptions::default())
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidConfig
    );
    let mut above = (0..2_000).map(|_| mk(5_000_000_000)).collect::<Vec<_>>();
    above.push(mk(1));
    assert_eq!(
        client
            .files()
            .compose(&bucket, "out", above, ComposeOptions::default())
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidConfig
    );
    assert_eq!(sim.calls().get("b2_start_large_file"), None);
}

#[derive(Debug)]
struct WrongCopyLength(Simulator);
impl b2_sdk::transport::HttpTransport for WrongCopyLength {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        let copy = request.uri().path().ends_with("b2_copy_part");
        Box::pin(async move {
            let mut response = b2_sdk::transport::HttpTransport::execute(&self.0, request).await?;
            if copy && response.status().is_success() {
                let mut value: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
                value["contentLength"] = serde_json::json!(4_999_999);
                *response.body_mut() = bytes::Bytes::from(value.to_string());
            }
            Ok(response)
        })
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        b2_sdk::transport::HttpTransport::execute_upload(&self.0, request)
    }
}

#[tokio::test]
async fn copy_part_inconsistent_response_fails() {
    let sim = Simulator::new();
    let bucket = sim.seed("compose-bad-copy");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(WrongCopyLength(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let src = client
        .files()
        .upload(
            &bucket,
            "src",
            bytes::Bytes::from(vec![7; 5_000_000]),
            b2_sdk::UploadOptions::default(),
        )
        .await
        .unwrap();
    let parts = vec![
        ComposePart::copy(
            src.file_id.clone(),
            Some(b2_sdk::files::copy::CopyRange::new(0, 4_999_999).unwrap()),
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let error = client
        .files()
        .compose(&bucket, "out", parts, ComposeOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Serialization);
    assert!(error.to_string().contains("range length mismatch"));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

async fn wait_for_cancel_call(sim: &Simulator) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if sim.calls().get("b2_cancel_large_file") == Some(&1) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("drop cleanup did not run");
}

#[tokio::test]
async fn compose_cancels_on_drop() {
    let sim = Simulator::new();
    let bucket = sim.seed("compose-drop");
    let started = Arc::new(tokio::sync::Notify::new());
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(StallComposeUpload {
                sim: sim.clone(),
                started: started.clone(),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let parts = vec![
        ComposePart::upload(
            Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
            5_000_000,
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let job = tokio::spawn(async move {
        client
            .files()
            .compose(&bucket, "out", parts, ComposeOptions::default())
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    job.abort();
    assert!(job.await.unwrap_err().is_cancelled());
    wait_for_cancel_call(&sim).await;
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

struct PanicReader;
impl tokio::io::AsyncRead for PanicReader {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        _: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        panic!("synthetic source panic")
    }
}
#[tokio::test]
async fn compose_cancels_on_panic() {
    let sim = Simulator::new();
    let bucket = sim.seed("compose-panic");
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
    let parts = vec![
        ComposePart::upload(Box::new(PanicReader), 5_000_000),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let job = tokio::spawn(async move {
        client
            .files()
            .compose(&bucket, "out", parts, ComposeOptions::default())
            .await
    });
    assert!(job.await.unwrap_err().is_panic());
    wait_for_cancel_call(&sim).await;
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[derive(Debug)]
struct LostComposeFinish {
    sim: Simulator,
    reported_sha1: Option<&'static str>,
    first: std::sync::atomic::AtomicBool,
}
impl b2_sdk::transport::HttpTransport for LostComposeFinish {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        let lose = request.uri().path().ends_with("b2_finish_large_file")
            && !self.first.swap(true, std::sync::atomic::Ordering::SeqCst);
        let lookup = request.uri().path().ends_with("b2_get_file_info");
        Box::pin(async move {
            let response = b2_sdk::transport::HttpTransport::execute(&self.sim, request).await?;
            // B2 normally returns "none" for multipart. Script a service checksum
            // only in the cases that explicitly exercise that stronger evidence.
            if lookup && let Some(sha1) = self.reported_sha1 {
                let (parts, bytes) = response.into_parts();
                let mut file: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                file["contentSha1"] = sha1.into();
                return Ok(http::Response::from_parts(
                    parts,
                    bytes::Bytes::from(file.to_string()),
                ));
            }
            if lose {
                Err(b2_sdk::transport::TransportError::outcome_unknown(
                    "synthetic lost finish response",
                ))
            } else {
                Ok(response)
            }
        })
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request)
    }
}
async fn compose_after_lost_finish(
    reported_sha1: Option<&'static str>,
    options: ComposeOptions,
) -> Result<b2_sdk::types::file::FileVersion, b2_sdk::Error> {
    let sim = Simulator::new();
    let bucket = sim.seed("compose-finish-reconcile");
    let (_, result) = compose_with_lost_finish(&sim, &bucket, reported_sha1, options).await;
    assert_eq!(sim.calls().get("b2_get_file_info"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
    result
}

async fn compose_with_lost_finish(
    sim: &Simulator,
    bucket: &b2_sdk::types::BucketId,
    reported_sha1: Option<&'static str>,
    options: ComposeOptions,
) -> (
    Client,
    Result<b2_sdk::types::file::FileVersion, b2_sdk::Error>,
) {
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(LostComposeFinish {
                sim: sim.clone(),
                reported_sha1,
                first: std::sync::atomic::AtomicBool::new(false),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let parts = vec![
        ComposePart::upload(
            Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
            5_000_000,
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let result = client.files().compose(bucket, "out", parts, options).await;
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&2));
    (client, result)
}

const COMPOSE_SHA1: &str = "a8dcca358ddb714ca2a65bcb7584c15e0cbb7e8f";
fn compose_with_digest() -> ComposeOptions {
    ComposeOptions::default()
        .with_whole_file_sha1(b2_sdk::types::Sha1Digest::from_hex(COMPOSE_SHA1).unwrap())
}

#[tokio::test(start_paused = true)]
async fn finish_timeout_reconciles_matching_compose_digest() {
    let file = compose_after_lost_finish(Some(COMPOSE_SHA1), compose_with_digest())
        .await
        .unwrap();
    assert_eq!(file.content_length, 5_000_001);
}

#[tokio::test(start_paused = true)]
async fn finish_timeout_reconciles_compose_start_digest_with_no_service_digest() {
    let file = compose_after_lost_finish(None, compose_with_digest())
        .await
        .unwrap();
    assert_eq!(file.content_sha1, b2_sdk::types::ContentSha1::None);
    assert_eq!(file.content_length, 5_000_001);
}

#[tokio::test(start_paused = true)]
async fn finish_timeout_without_content_identity_stays_unknown() {
    for (reported, options) in [
        (
            Some("0000000000000000000000000000000000000000"),
            compose_with_digest(),
        ),
        (None, ComposeOptions::default()),
        (Some(COMPOSE_SHA1), ComposeOptions::default()),
    ] {
        let error = compose_after_lost_finish(reported, options)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::Timeout);
        assert_eq!(error.orphaned_file_id(), None);
    }
}

#[tokio::test(start_paused = true)]
async fn compose_finish_reconciliation_404_preserves_timeout_and_upload_id() {
    use b2_sdk::transport::ScriptedFailure;

    // Reject both finish requests. The first response is lost, and file info
    // returns a real simulator 404 because the upload has not been finalized.
    let sim = Simulator::new().with_failures(vec![
        ScriptedFailure::new(
            "b2_finish_large_file",
            1,
            400,
            "bad_request",
            "not finished",
        ),
        ScriptedFailure::new(
            "b2_finish_large_file",
            2,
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
    let bucket = sim.seed("compose-finish-unfinished");
    let (client, result) =
        compose_with_lost_finish(&sim, &bucket, None, compose_with_digest()).await;
    let error = result.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Timeout);
    assert_eq!(error.status(), None);
    assert_eq!(sim.calls().get("b2_get_file_info"), Some(&1));
    assert_compose_orphan_id(&client, &bucket, &error).await;
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
}

#[test]
fn compose_drop_during_runtime_shutdown() {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let outcome = std::panic::catch_unwind(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let sim = Simulator::new();
                let bucket = sim.seed("compose-runtime-shutdown");
                let started = Arc::new(tokio::sync::Notify::new());
                let client = Client::new(
                    "id",
                    "simulator-key",
                    ClientOptions::new()
                        .with_transport(Arc::new(StallComposeUpload {
                            sim,
                            started: started.clone(),
                        }))
                        .with_api_base("http://b2sim.invalid")
                        .with_danger_accept_any_host(),
                )
                .await
                .unwrap();
                let parts = vec![
                    ComposePart::upload(
                        Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
                        5_000_000,
                    ),
                    ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
                ];
                tokio::spawn(async move {
                    client
                        .files()
                        .compose(&bucket, "out", parts, ComposeOptions::default())
                        .await
                });
                tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
                    .await
                    .unwrap();
            });
            runtime.shutdown_timeout(std::time::Duration::from_millis(100));
        });
        send.send(outcome.is_ok()).unwrap();
    });
    assert!(
        receive
            .recv_timeout(std::time::Duration::from_secs(8))
            .expect("runtime shutdown blocked")
    );
}

#[derive(Debug)]
struct RecordCompose {
    sim: Simulator,
    events: std::sync::Mutex<Vec<(String, serde_json::Value)>>,
}
impl b2_sdk::transport::HttpTransport for RecordCompose {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        let path = request.uri().path().rsplit('/').next().unwrap().to_owned();
        let body = serde_json::from_slice(request.body()).unwrap_or(serde_json::Value::Null);
        self.events.lock().unwrap().push((path, body));
        b2_sdk::transport::HttpTransport::execute(&self.sim, request)
    }
    fn execute_stream(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<b2_sdk::transport::ResponseBody>, b2_sdk::transport::TransportError>,
    > {
        b2_sdk::transport::HttpTransport::execute_stream(&self.sim, request)
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        let path = if request.uri().path().contains("/upload/part/") {
            "b2_upload_part"
        } else {
            "b2_upload_file"
        };
        let headers = serde_json::json!({"number":request.headers().get("x-bz-part-number").and_then(|v| v.to_str().ok()),"length":request.headers().get("content-length").and_then(|v| v.to_str().ok()),"sha1":request.headers().get("x-bz-content-sha1").and_then(|v| v.to_str().ok())});
        self.events.lock().unwrap().push((path.into(), headers));
        b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request)
    }
}
#[tokio::test]
async fn compose_upload_copy_upload_preserves_order_and_hashes() {
    use futures_util::StreamExt;
    use sha1::{Digest, Sha1};

    let sim = Simulator::new();
    let bucket = sim.seed("compose-upload-copy-upload");
    let transport = Arc::new(RecordCompose {
        sim,
        events: std::sync::Mutex::new(Vec::new()),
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
    let uploaded = vec![11u8; 5_000_000];
    let copied = vec![7u8; 5_000_000];
    let source = client
        .files()
        .upload(
            &bucket,
            "src",
            bytes::Bytes::from(copied.clone()),
            b2_sdk::UploadOptions::default(),
        )
        .await
        .unwrap();
    let expected_hashes = vec![
        b2_sdk::types::Sha1Digest(Sha1::digest(&uploaded).into()).to_string(),
        source.content_sha1.to_string(),
        b2_sdk::types::Sha1Digest(Sha1::digest(b"end").into()).to_string(),
    ];
    transport.events.lock().unwrap().clear();
    let parts = vec![
        ComposePart::upload(Box::new(std::io::Cursor::new(uploaded.clone())), 5_000_000),
        ComposePart::copy(
            source.file_id.clone(),
            Some(b2_sdk::files::copy::CopyRange::new(0, 4_999_999).unwrap()),
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(b"end".to_vec())), 3),
    ];
    let result = client
        .files()
        .compose(&bucket, "out", parts, ComposeOptions::default())
        .await
        .unwrap();
    let events = transport.events.lock().unwrap().clone();
    assert_eq!(
        events
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        vec![
            "b2_start_large_file",
            "b2_get_upload_part_url",
            "b2_upload_part",
            "b2_copy_part",
            "b2_upload_part",
            "b2_finish_large_file",
        ]
    );
    assert_eq!(events[2].1["number"], "1");
    assert_eq!(events[2].1["sha1"], expected_hashes[0]);
    assert_eq!(events[3].1["partNumber"], 2);
    assert_eq!(events[3].1["sourceFileId"], source.file_id.as_str());
    assert_eq!(events[4].1["number"], "3");
    assert_eq!(events[4].1["sha1"], expected_hashes[2]);
    assert_eq!(
        events[5].1["partSha1Array"],
        serde_json::json!(expected_hashes)
    );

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
    let expected = [uploaded.as_slice(), copied.as_slice(), b"end"].concat();
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn compose_calls_in_expected_order_and_finishes_with_ordered_hashes() {
    let sim = Simulator::new();
    let bucket = sim.seed("compose-order");
    let transport = Arc::new(RecordCompose {
        sim,
        events: std::sync::Mutex::new(Vec::new()),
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
    let src = client
        .files()
        .upload(
            &bucket,
            "src",
            bytes::Bytes::from(vec![7; 5_000_000]),
            b2_sdk::UploadOptions::default(),
        )
        .await
        .unwrap();
    let first_sha = src.content_sha1.to_string();
    transport.events.lock().unwrap().clear();
    let parts = vec![
        ComposePart::copy(
            src.file_id.clone(),
            Some(b2_sdk::files::copy::CopyRange::new(0, 4_999_999).unwrap()),
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(b"abc".to_vec())), 3),
    ];
    client
        .files()
        .compose(&bucket, "out", parts, ComposeOptions::default())
        .await
        .unwrap();
    let events = transport.events.lock().unwrap();
    assert_eq!(
        events
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        vec![
            "b2_start_large_file",
            "b2_copy_part",
            "b2_get_upload_part_url",
            "b2_upload_part",
            "b2_finish_large_file"
        ]
    );
    assert_eq!(events[0].1["fileName"], "out");
    assert_eq!(events[0].1["contentType"], "application/octet-stream");
    assert!(events[0].1.get("serverSideEncryption").is_none());
    assert_eq!(events[1].1["sourceFileId"], src.file_id.as_str());
    assert_eq!(events[1].1["partNumber"], 1);
    assert_eq!(events[1].1["range"], "bytes=0-4999999");
    assert_eq!(events[3].1["number"], "2");
    assert_eq!(events[3].1["length"], "3");
    assert_eq!(
        events[3].1["sha1"],
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    assert_eq!(
        events[4].1["partSha1Array"],
        serde_json::json!([first_sha, "a9993e364706816aba3e25717850c26c9cd0d89d"])
    );
}

#[derive(Debug)]
struct WrongUploadDigest(Simulator);
impl b2_sdk::transport::HttpTransport for WrongUploadDigest {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        b2_sdk::transport::HttpTransport::execute(&self.0, request)
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        let part = request.uri().path().contains("/upload/part/");
        Box::pin(async move {
            let mut response =
                b2_sdk::transport::HttpTransport::execute_upload(&self.0, request).await?;
            if part && response.status().is_success() {
                let mut value: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
                value["contentSha1"] =
                    serde_json::json!("0000000000000000000000000000000000000000");
                *response.body_mut() = bytes::Bytes::from(value.to_string());
            }
            Ok(response)
        })
    }
}
#[tokio::test]
async fn upload_part_inconsistent_response_cancels() {
    let sim = Simulator::new();
    let bucket = sim.seed("compose-bad-upload-digest");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(WrongUploadDigest(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let parts = vec![
        ComposePart::upload(
            Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
            5_000_000,
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let error = client
        .files()
        .compose(&bucket, "out", parts, ComposeOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Serialization);
    assert!(error.to_string().contains("inconsistent upload part"));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[derive(Debug)]
struct HoldFirstPart {
    sim: Simulator,
    first: Arc<tokio::sync::Notify>,
    second: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Semaphore>,
    count: std::sync::atomic::AtomicUsize,
}
impl b2_sdk::transport::HttpTransport for HoldFirstPart {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        b2_sdk::transport::HttpTransport::execute(&self.sim, request)
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        let index = self.count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            if index == 1 {
                self.second.notify_one();
            }
            let response =
                b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request).await?;
            if index == 0 {
                self.first.notify_one();
                self.release.acquire().await.unwrap().forget();
            }
            Ok(response)
        })
    }
}
#[tokio::test]
async fn compose_parts_processed_sequentially() {
    let sim = Simulator::new();
    let bucket = sim.seed("compose-sequential");
    let first = Arc::new(tokio::sync::Notify::new());
    let second = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(HoldFirstPart {
                sim,
                first: first.clone(),
                second: second.clone(),
                release: release.clone(),
                count: std::sync::atomic::AtomicUsize::new(0),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let parts = vec![
        ComposePart::upload(
            Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
            5_000_000,
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let job = tokio::spawn(async move {
        client
            .files()
            .compose(&bucket, "out", parts, ComposeOptions::default())
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), first.notified())
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), second.notified())
            .await
            .is_err(),
        "second part began before first completed"
    );
    release.add_permits(1);
    let file = tokio::time::timeout(std::time::Duration::from_secs(5), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(file.content_length, 5_000_001);
}

#[tokio::test(start_paused = true)]
async fn compose_bounds_stalled_cleanup() {
    let sim = Simulator::new();
    let bucket = sim.seed("compose-cleanup-timeout");
    let started = Arc::new(tokio::sync::Notify::new());
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(StallFirstCancel {
                sim,
                started: started.clone(),
                seen: std::sync::atomic::AtomicBool::new(false),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let parts = vec![
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![1])), 5_000_000),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let job = {
        let client = client.clone();
        let bucket = bucket.clone();
        tokio::spawn(async move {
            client
                .files()
                .compose(&bucket, "out", parts, ComposeOptions::default())
                .await
        })
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    tokio::time::advance(std::time::Duration::from_secs(29)).await;
    tokio::task::yield_now().await;
    assert!(!job.is_finished(), "cleanup timed out before 30 seconds");
    tokio::time::advance(std::time::Duration::from_secs(2)).await;
    let error = job.await.unwrap().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StreamIo);
    assert!(error.to_string().contains("cleanup failed or timed out"));
    assert_compose_orphan_id(&client, &bucket, &error).await;
}

#[tokio::test]
async fn compose_overlapping_copy_ranges_repeat_source_bytes() {
    use b2_sdk::files::copy::CopyRange;
    use futures_util::StreamExt;
    let sim = Simulator::new();
    let bucket = sim.seed("compose-overlap");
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
    let mut source_bytes = vec![7; 10_000_000];
    source_bytes[5_000_000..].fill(8);
    let source = client
        .files()
        .upload(
            &bucket,
            "src",
            bytes::Bytes::from(source_bytes),
            b2_sdk::UploadOptions::default(),
        )
        .await
        .unwrap();
    let range = CopyRange::new(5_000_000, 9_999_999).unwrap();
    let parts = vec![
        ComposePart::copy(source.file_id.clone(), Some(range)),
        ComposePart::copy(source.file_id.clone(), Some(range)),
    ];
    let file = client
        .files()
        .compose(&bucket, "out", parts, ComposeOptions::default())
        .await
        .unwrap();
    let mut stream = client
        .files()
        .download_by_id(
            &file.file_id,
            b2_sdk::files::download::DownloadOptions::default(),
        )
        .await
        .unwrap();
    let mut data = Vec::new();
    while let Some(chunk) = stream.next().await {
        data.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(data.len(), 10_000_000);
    assert!(
        data.iter().all(|byte| *byte == 8),
        "copy output must contain only the selected second half"
    );
}

#[tokio::test]
async fn copied_range_size_boundaries_are_rejected_before_start() {
    use b2_sdk::files::copy::CopyRange;
    use b2_sdk::types::FileId;
    let sim = Simulator::new();
    let bucket = sim.seed("compose-copy-bounds");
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
    for (start, end) in [(5_000_000, 9_999_998), (5_000_000, 5_005_000_000)] {
        let parts = vec![
            ComposePart::copy(
                FileId::new("source").unwrap(),
                Some(CopyRange::new(start, end).unwrap()),
            ),
            ComposePart::upload(Box::new(std::io::Cursor::new(vec![1])), 1),
        ];
        let error = client
            .files()
            .compose(&bucket, "out", parts, ComposeOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
        assert!(error.to_string().contains("part 1"));
    }
    assert_eq!(sim.calls().get("b2_start_large_file"), None);
}

#[tokio::test(start_paused = true)]
async fn compose_upload_retry_attempts_are_capped_at_five() {
    use b2_sdk::transport::ScriptedFailure;
    let failures = (1..=20)
        .map(|n| ScriptedFailure::new("b2_upload_part", n, 429, "too_many_requests", "retry"))
        .collect();
    let sim = Simulator::new().with_failures(failures);
    let bucket = sim.seed("compose-attempt-cap");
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
    let parts = vec![
        ComposePart::upload(
            Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
            5_000_000,
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    assert!(
        client
            .files()
            .compose(&bucket, "out", parts, ComposeOptions::default())
            .await
            .is_err()
    );
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&5));
    assert_eq!(sim.calls().get("b2_get_upload_part_url"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
}

#[tokio::test]
async fn compose_reads_only_declared_source_length() {
    use futures_util::StreamExt;
    let sim = Simulator::new();
    let bucket = sim.seed("compose-oversize-source");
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
    let mut source = vec![1; 5_000_000];
    source.extend_from_slice(b"must not be uploaded");
    let parts = vec![
        ComposePart::upload(Box::new(std::io::Cursor::new(source)), 5_000_000),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let result = client
        .files()
        .compose(&bucket, "out", parts, ComposeOptions::default())
        .await
        .unwrap();
    let mut stream = client
        .files()
        .download_by_id(
            &result.file_id,
            b2_sdk::files::download::DownloadOptions::default(),
        )
        .await
        .unwrap();
    let mut actual = Vec::new();
    while let Some(chunk) = stream.next().await {
        actual.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(actual.len(), 5_000_001);
    assert!(actual[..5_000_000].iter().all(|byte| *byte == 1));
    assert_eq!(actual[5_000_000], 2);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[derive(Debug)]
struct IncorrectPartResponse {
    sim: Simulator,
    field: &'static str,
    value: serde_json::Value,
}
impl b2_sdk::transport::HttpTransport for IncorrectPartResponse {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        b2_sdk::transport::HttpTransport::execute(&self.sim, request)
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        let part = request.uri().path().contains("/upload/part/");
        Box::pin(async move {
            let mut response =
                b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request).await?;
            if part && response.status().is_success() {
                let mut body: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
                body[self.field] = self.value.clone();
                *response.body_mut() = bytes::Bytes::from(body.to_string());
            }
            Ok(response)
        })
    }
}
#[tokio::test]
async fn compose_rejects_each_inconsistent_upload_part_response_field() {
    for (field, value) in [
        ("fileId", serde_json::json!("wrong")),
        ("partNumber", serde_json::json!(2)),
        ("contentLength", serde_json::json!(4999999)),
        (
            "contentSha1",
            serde_json::json!("0000000000000000000000000000000000000000"),
        ),
    ] {
        let sim = Simulator::new();
        let bucket = sim.seed("compose-response-fields");
        let client = Client::new(
            "id",
            "simulator-key",
            ClientOptions::new()
                .with_transport(Arc::new(IncorrectPartResponse {
                    sim: sim.clone(),
                    field,
                    value,
                }))
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        let parts = vec![
            ComposePart::upload(
                Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
                5_000_000,
            ),
            ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
        ];
        let error = client
            .files()
            .compose(&bucket, "out", parts, ComposeOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Serialization, "field {field}");
        assert!(
            error.to_string().contains("inconsistent upload part"),
            "field {field}"
        );
        assert_eq!(
            sim.calls().get("b2_cancel_large_file"),
            Some(&1),
            "field {field}"
        );
        assert_eq!(
            sim.calls().get("b2_finish_large_file"),
            None,
            "field {field}"
        );
    }
}

#[tokio::test]
async fn pre_cancelled_compose_sends_no_start_or_cancel_request() {
    use b2_sdk::files::compose::ComposeCancellation;
    let sim = Simulator::new();
    let bucket = sim.seed("compose-pre-cancel");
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
    let token = ComposeCancellation::new();
    token.cancel();
    let parts = vec![
        ComposePart::upload(
            Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
            5_000_000,
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let error = client
        .files()
        .compose(
            &bucket,
            "out",
            parts,
            ComposeOptions::default().with_cancellation(token),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Cancelled);
    assert_eq!(sim.calls().get("b2_start_large_file"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[tokio::test]
async fn compose_reader_error_is_preserved_and_cancels_started_file() {
    struct BrokenReader;
    impl tokio::io::AsyncRead for BrokenReader {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "source closed",
            )))
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("compose-read-error");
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
        .compose(
            &bucket,
            "out",
            vec![
                ComposePart::upload(Box::new(BrokenReader), 5_000_000),
                ComposePart::upload(Box::new(std::io::Cursor::new(b"x")), 1),
            ],
            ComposeOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StreamIo);
    let cause = std::error::Error::source(&error)
        .unwrap()
        .downcast_ref::<std::io::Error>()
        .unwrap();
    assert_eq!(cause.kind(), std::io::ErrorKind::BrokenPipe);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_get_upload_part_url"), None);
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[tokio::test]
async fn compose_rejects_mismatched_part_endpoint_before_upload() {
    use b2_sdk::transport::{HttpTransport, ScriptedFailure};
    use bytes::Bytes;
    use serde_json::{Value, json};

    let sim = Simulator::new();
    let bucket = sim.seed("compose-mismatched-endpoint");
    let simulator_request = |operation: &str, body: Value| {
        http::Request::post(format!("/b2api/v4/{operation}"))
            .header("authorization", "simulator-token")
            .body(Bytes::from(body.to_string()))
            .unwrap()
    };
    let other = sim
        .execute(simulator_request(
            "b2_start_large_file",
            json!({"bucketId": bucket, "fileName": "other", "contentType": "b2/x-auto"}),
        ))
        .await
        .unwrap();
    assert!(other.status().is_success());
    let other: Value = serde_json::from_slice(other.body()).unwrap();
    let other_id = other["fileId"].as_str().unwrap();

    // Use a non-writable fixture endpoint so the test can detect a POST without
    // writing to another upload.
    let sim = sim.with_failures(vec![ScriptedFailure {
        endpoint: "b2_get_upload_part_url".into(),
        nth: 1,
        status: 200,
        body: json!({
            "fileId": other_id,
            "uploadUrl": "http://b2sim.invalid/upload/part/unused",
            "authorizationToken": "simulator-token"
        })
        .to_string(),
    }]);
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
    let error = client
        .files()
        .compose(
            &bucket,
            "out",
            vec![
                ComposePart::upload(
                    Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
                    5_000_000,
                ),
                ComposePart::upload(Box::new(std::io::Cursor::new(b"x")), 1),
            ],
            ComposeOptions::default(),
        )
        .await
        .unwrap_err();

    let calls = sim.calls();
    assert_eq!(calls.get("b2_get_upload_part_url"), Some(&1));
    assert_eq!(
        calls.get("b2_upload_part"),
        None,
        "compose attempted a part upload after receiving an endpoint for a different file"
    );
    assert_eq!(error.kind(), ErrorKind::Serialization);
    assert!(
        error
            .to_string()
            .contains("part upload endpoint file ID does not match")
    );
    assert_eq!(calls.get("b2_cancel_large_file"), Some(&1));
    assert_eq!(calls.get("b2_finish_large_file"), None);

    let parts = sim
        .execute(simulator_request(
            "b2_list_parts",
            json!({"fileId": other_id}),
        ))
        .await
        .unwrap();
    assert!(parts.status().is_success());
    let parts: Value = serde_json::from_slice(parts.body()).unwrap();
    assert_eq!(parts["parts"], json!([]));
}

#[tokio::test]
async fn compose_rejects_bad_part_endpoint_replies_and_cancels_the_start() {
    use b2_sdk::transport::ScriptedFailure;
    for (status, response, kind, diagnostic) in [
        (
            403,
            r#"{"code":"access_denied","message":"denied"}"#,
            ErrorKind::Api,
            "access_denied",
        ),
        (
            200,
            "{",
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
            r#"{"uploadUrl":"http://b2sim.invalid/part"}"#,
            ErrorKind::Serialization,
            "missing part upload token",
        ),
        (
            200,
            r#"{"uploadUrl":"http://b2sim.invalid/part","authorizationToken":"invalid\ntoken","fileId":"FIRST_STARTED_FILE"}"#,
            ErrorKind::InvalidConfig,
            "invalid part token",
        ),
    ] {
        let sim = Simulator::new();
        let bucket = sim.seed("compose-bad-endpoint");
        // Bucket creation uses sequence 1, so the compose start uses 2.
        let started_id = format!("4_z{bucket}_f0000000000000002");
        let sim = sim.with_failures(vec![ScriptedFailure {
            endpoint: "b2_get_upload_part_url".into(),
            nth: 1,
            status,
            body: response.replace("FIRST_STARTED_FILE", &started_id),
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
            .compose(
                &bucket,
                "out",
                vec![
                    ComposePart::upload(
                        Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
                        5_000_000,
                    ),
                    ComposePart::upload(Box::new(std::io::Cursor::new(b"x")), 1),
                ],
                ComposeOptions::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert!(error.to_string().contains(diagnostic), "{error}");
        let calls = sim.calls();
        assert_eq!(calls.get("b2_start_large_file"), Some(&1));
        assert_eq!(calls.get("b2_cancel_large_file"), Some(&1));
        assert_eq!(calls.get("b2_upload_part"), None);
        assert_eq!(calls.get("b2_finish_large_file"), None);
    }
}

#[tokio::test]
async fn compose_does_not_finish_after_a_premature_or_malformed_part_response() {
    use b2_sdk::transport::{BoxFuture, HttpTransport, RequestBody, TransportError};
    use bytes::Bytes;
    use futures_util::StreamExt as _;
    use http::{Request, Response};

    #[derive(Debug)]
    struct InvalidPartResponse {
        simulator: Simulator,
        consume_body: bool,
    }
    impl HttpTransport for InvalidPartResponse {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.simulator.execute(request)
        }
        fn execute_upload(
            &self,
            request: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async move {
                if self.consume_body {
                    let mut stream = request.into_body();
                    let mut count = 0;
                    while let Some(chunk) = stream.next().await {
                        count += chunk.unwrap().len();
                    }
                    assert_eq!(count, 5_000_000);
                }
                Ok(Response::new(Bytes::from_static(b"{}")))
            })
        }
    }

    for (consume_body, kind, diagnostic) in [
        (
            false,
            ErrorKind::StreamIo,
            "part response arrived before the body was consumed",
        ),
        (
            true,
            ErrorKind::Serialization,
            "invalid upload part response",
        ),
    ] {
        let sim = Simulator::new();
        let bucket = sim.seed("compose-invalid-part-response");
        let transport = Arc::new(InvalidPartResponse {
            simulator: sim.clone(),
            consume_body,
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
        let error = client
            .files()
            .compose(
                &bucket,
                "out",
                vec![
                    ComposePart::upload(
                        Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
                        5_000_000,
                    ),
                    ComposePart::upload(Box::new(std::io::Cursor::new(b"x")), 1),
                ],
                ComposeOptions::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert!(error.to_string().contains(diagnostic), "{error}");
        assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
        assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    }
}

#[test]
fn compose_rustdoc_describes_post_commit_checksum_mismatch() {
    let source = include_str!("../src/files/compose.rs");
    let (docs, _) = source.split_once("pub async fn compose(").unwrap();
    let (_, docs) = docs.rsplit_once("/// Compose parts sequentially").unwrap();
    let docs = docs.replace("///", " ");
    let docs = docs.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(docs.contains(
        "A contradictory finish digest returns a checksum mismatch after the file is committed"
    ));
    assert!(
        docs.contains("The committed file ID is available through [`Error::orphaned_file_id`]")
    );
}

#[derive(Debug)]
struct ContradictoryComposeFinish {
    sim: Simulator,
    committed: std::sync::Mutex<Option<String>>,
}

impl b2_sdk::transport::HttpTransport for ContradictoryComposeFinish {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        let finish = request.uri().path().ends_with("b2_finish_large_file");
        Box::pin(async move {
            let response = b2_sdk::transport::HttpTransport::execute(&self.sim, request).await?;
            if !finish || !response.status().is_success() {
                return Ok(response);
            }
            let (parts, bytes) = response.into_parts();
            let mut file: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            *self.committed.lock().unwrap() = Some(file["fileId"].as_str().unwrap().to_owned());
            file["contentSha1"] = "0000000000000000000000000000000000000000".into();
            Ok(http::Response::from_parts(
                parts,
                bytes::Bytes::from(file.to_string()),
            ))
        })
    }

    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request)
    }
}

#[tokio::test]
async fn compose_checksum_mismatch_exposes_committed_file_id() {
    let sim = Simulator::new();
    let bucket = sim.seed("compose-conflicting-finish");
    let transport = Arc::new(ContradictoryComposeFinish {
        sim: sim.clone(),
        committed: std::sync::Mutex::new(None),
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
    let parts = vec![
        ComposePart::upload(
            Box::new(std::io::Cursor::new(vec![1; 5_000_000])),
            5_000_000,
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(vec![2])), 1),
    ];
    let error = client
        .files()
        .compose(&bucket, "out", parts, compose_with_digest())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ChecksumMismatch);
    let committed = transport.committed.lock().unwrap().clone().unwrap();
    assert_eq!(
        error.orphaned_file_id().map(|id| id.as_str()),
        Some(committed.as_str())
    );
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}
