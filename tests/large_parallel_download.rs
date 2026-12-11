#![cfg(feature = "unstable-data-plane")]
#![cfg(feature = "simulator")]
use b2_sdk::files::download::Verification;
use b2_sdk::files::parallel::{ParallelDownloadOptions, ParallelDownloadTarget};
use b2_sdk::types::BucketName;
use b2_sdk::{Client, ClientOptions};
use bytes::Bytes;
use futures_util::StreamExt;
use std::sync::Arc;

#[tokio::test]
async fn simulator_parallel_download_empty_by_name_succeeds() {
    let simulator = b2_sdk::transport::Simulator::new();
    let bucket = simulator.seed("parallel-empty");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(simulator.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    client
        .files()
        .upload(
            &bucket,
            "empty",
            Bytes::new(),
            b2_sdk::UploadOptions::default(),
        )
        .await
        .unwrap();
    let mut reader = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Name {
                bucket: BucketName::new("parallel-empty").unwrap(),
                name: "empty".into(),
            },
            ParallelDownloadOptions::default(),
        )
        .await
        .unwrap();
    assert!(reader.next().await.is_none());
    assert_eq!(reader.metadata().content_length, 0);
}

#[tokio::test]
async fn simulator_parallel_download_verifies_at_advertised_length() {
    let simulator = b2_sdk::transport::Simulator::new();
    let bucket = simulator.seed("parallel-verification");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(simulator))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let file = client
        .files()
        .upload(
            &bucket,
            "payload",
            Bytes::from_static(b"abc"),
            b2_sdk::UploadOptions::default(),
        )
        .await
        .unwrap();
    let mut stream = client
        .files()
        .parallel_download(
            ParallelDownloadTarget::Id(file.file_id.clone()),
            ParallelDownloadOptions::default().with_chunk_size(2),
        )
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while (bytes.len() as u64) < stream.metadata().content_length {
        bytes.extend_from_slice(&stream.next().await.unwrap().unwrap());
    }
    assert_eq!(bytes, b"abc");
    assert_eq!(stream.verification(), Verification::Verified);
}

#[tokio::test]
async fn oversized_parallel_chunks_are_rejected_before_download() {
    let simulator = b2_sdk::transport::Simulator::new();
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(simulator.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let before = simulator.calls();
    for size in [isize::MAX as u64 + 1, i64::MAX as u64 + 1] {
        let result = client
            .files()
            .parallel_download(
                ParallelDownloadTarget::Name {
                    bucket: BucketName::new("parallel-boundary").unwrap(),
                    name: "missing".into(),
                },
                ParallelDownloadOptions::default().with_chunk_size(size),
            )
            .await;
        let error = match result {
            Ok(_) => panic!("oversized chunk accepted"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    }
    assert_eq!(simulator.calls(), before);
}
