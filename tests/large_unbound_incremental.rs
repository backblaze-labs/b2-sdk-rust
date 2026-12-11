#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
//! Public one-shot stream contracts with the offline simulator.
use b2_sdk::transport::Simulator;
use b2_sdk::{
    Client, ClientOptions, ErrorKind, UploadBody, UploadOptions, UploadStream, UploadVerification,
};
use bytes::Bytes;
use std::sync::Arc;

#[tokio::test]
async fn one_shot_stream_open_is_single_use() {
    let source = UploadStream::new(futures_util::stream::iter(vec![Ok(Bytes::from_static(
        b"abc",
    ))]));
    let _first = source.open().await.unwrap();
    let error = source.open().await.err().expect("second open must fail");
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(source.len(), None);
    assert!(!source.replayable());
}

#[tokio::test]
async fn unknown_stream_threshold_and_checksum_semantics() {
    for (size, large) in [
        (0, false),
        (3, false),
        (5_000_000, false),
        (5_000_001, true),
    ] {
        let sim = Simulator::new();
        let bucket = sim.seed("stream-boundaries");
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
        let bytes = Bytes::from(vec![7; size]);
        let source = UploadStream::new(futures_util::stream::iter(vec![Ok(bytes)]));
        let file = client
            .files()
            .upload(
                &bucket,
                "stream",
                source,
                UploadOptions::default()
                    .with_part_size(5_000_000)
                    .with_concurrency(1),
            )
            .await
            .unwrap();
        assert_eq!(file.content_length, size as u64);
        assert_eq!(sim.calls().contains_key("b2_start_large_file"), large);
        assert_eq!(sim.calls().contains_key("b2_upload_file"), !large);
        if large {
            assert!(!file.file_info.contains_key("large_file_sha1"));
            assert_eq!(
                file.whole_file_verification(),
                UploadVerification::Unavailable
            );
            assert_eq!(sim.calls().get("b2_upload_part"), Some(&2));
        } else {
            assert_eq!(file.whole_file_verification(), UploadVerification::Verified);
        }
    }
}

#[tokio::test]
async fn one_shot_stream_read_failure_is_not_retried() {
    let sim = Simulator::new();
    let bucket = sim.seed("stream-read-error");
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
    let source = UploadStream::new(futures_util::stream::iter(vec![Err(
        std::io::Error::other("source failed"),
    )]));
    let error = client
        .files()
        .upload(&bucket, "bad", source, UploadOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StreamIo);
    assert!(!error.is_retryable());
    assert!(!sim.calls().contains_key("b2_start_large_file"));
    assert!(!sim.calls().contains_key("b2_upload_file"));
}

#[tokio::test]
async fn uneven_stream_chunks_produce_exact_part_headers_and_ordered_finish() {
    use b2_sdk::transport::{BoxFuture, HttpTransport, RequestBody, TransportError};
    use http::{Request, Response};
    use std::sync::Mutex;
    #[derive(Debug)]
    struct Capture {
        sim: Simulator,
        parts: Mutex<Vec<(String, String, String)>>,
        finishes: Mutex<Vec<serde_json::Value>>,
    }
    impl HttpTransport for Capture {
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
            self.sim.execute(request)
        }
        fn execute_upload(
            &self,
            request: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let h = request.headers();
            self.parts.lock().unwrap().push((
                h["x-bz-part-number"].to_str().unwrap().into(),
                h["content-length"].to_str().unwrap().into(),
                h["x-bz-content-sha1"].to_str().unwrap().into(),
            ));
            self.sim.execute_upload(request)
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("uneven-slabs");
    let capture = Arc::new(Capture {
        sim: sim.clone(),
        parts: Mutex::new(Vec::new()),
        finishes: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(capture.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let chunks = vec![
        Ok(Bytes::from(vec![1; 2_000_000])),
        Ok(Bytes::from(vec![1; 3_000_000])),
        Ok(Bytes::from_static(&[2])),
    ];
    let file = client
        .files()
        .upload(
            &bucket,
            "uneven",
            UploadStream::new(futures_util::stream::iter(chunks)),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1),
        )
        .await
        .unwrap();
    let first = "3156039fd71e182ec1edcddda5c0071339cc4d5e";
    let last = "c4ea21bb365bbeeaf5f2c654883e56d11e43c44e";
    assert_eq!(
        *capture.parts.lock().unwrap(),
        vec![
            ("1".into(), "5000040".into(), "hex_digits_at_end".into()),
            ("2".into(), "41".into(), "hex_digits_at_end".into())
        ]
    );
    assert_eq!(
        capture.finishes.lock().unwrap()[0]["partSha1Array"],
        serde_json::json!([first, last])
    );
    assert_eq!(
        file.whole_file_verification(),
        UploadVerification::Unavailable
    );
    assert!(!file.file_info.contains_key("large_file_sha1"));
}

#[tokio::test]
async fn supplied_digest_on_one_shot_stream_is_recorded_and_verified() {
    let sim = Simulator::new();
    let bucket = sim.seed("stream-supplied");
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
    let digest =
        b2_sdk::types::Sha1Digest::from_hex("e54bfd5abbbbbaa8e16fc4313d7078b1b31fcf69").unwrap();
    let source = UploadStream::new(futures_util::stream::once(async {
        Ok(Bytes::from(vec![23; 5_000_001]))
    }));
    let file = client
        .files()
        .upload(
            &bucket,
            "verified",
            source,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_whole_file_sha1(digest),
        )
        .await
        .unwrap();
    assert_eq!(
        file.file_info.get("large_file_sha1"),
        Some(&digest.to_string())
    );
    assert_eq!(file.whole_file_verification(), UploadVerification::Verified);
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[test]
fn stream_plan_identifies_d7_paths_and_independent_oracles() {
    let plan = include_str!("../docs/exec-plans/active/large-unbound-incremental/plan.md");
    assert!(plan.contains("unknown_length_replayable_multipart_hashes_before_start"));
    assert!(plan.contains("unknown_stream_preserves_caller_supplied_sha1"));
    assert!(plan.contains("unknown_stream_threshold_and_checksum_semantics"));
    assert!(!plan.contains("unknown_length_stream_dispatches_single_and_multipart_at_threshold"));
    assert!(plan.contains("uneven_stream_chunks_produce_exact_part_headers_and_ordered_finish"));
    assert!(plan.contains("fixed independent SHA-1 literals"));
    assert!(plan.contains("single-pass sources"));
}

#[tokio::test]
async fn short_unfused_stream_is_not_polled_after_eof() {
    let sim = Simulator::new();
    let bucket = sim.seed("short-unfused");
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
    let stream = futures_util::stream::unfold(0, |state| async move {
        if state == 0 {
            Some((Ok(Bytes::from_static(b"abc")), 1))
        } else {
            None
        }
    });
    let file = client
        .files()
        .upload(
            &bucket,
            "short",
            UploadStream::new(stream),
            UploadOptions::default().with_part_size(5_000_000),
        )
        .await
        .unwrap();
    assert_eq!(file.content_length, 3);
    assert_eq!(sim.calls().get("b2_upload_file"), Some(&1));
    assert!(!sim.calls().contains_key("b2_start_large_file"));
}
