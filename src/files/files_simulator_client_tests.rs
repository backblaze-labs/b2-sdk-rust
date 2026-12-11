use crate::files::download::{DownloadOptions, Verification};
use crate::files::{FileEntry, ListOptions};
use crate::transport::{HttpTransport, Simulator};
use crate::types::{BucketId, BucketName};
use crate::{Client, ClientOptions};
use bytes::Bytes;
use futures_util::StreamExt;
use http::Request;
use std::sync::Arc;

async fn seeded_client() -> (Client, BucketId, BucketName) {
    let simulator = Simulator::new();
    let id = simulator.seed("simulator-client-test");
    let name = BucketName::new("simulator-client-test").unwrap();
    let client = Client::new(
        "test-key",
        "test-secret",
        ClientOptions::new()
            .with_transport(Arc::new(simulator.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let response = client
        .send_api(
            "b2_get_upload_url",
            Bytes::from(serde_json::json!({"bucketId": id}).to_string()),
        )
        .await
        .unwrap();
    assert!(response.status().is_success());
    let data: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    for _ in 0..2 {
        let request = Request::post(data["uploadUrl"].as_str().unwrap())
            .header(
                "authorization",
                data["authorizationToken"].as_str().unwrap(),
            )
            .header("x-bz-file-name", "dir%2Ffile.txt")
            .header(
                "x-bz-content-sha1",
                "a9993e364706816aba3e25717850c26c9cd0d89d",
            )
            .header("content-type", "text/plain")
            .header("content-length", "3")
            .body(Bytes::from_static(b"abc"))
            .unwrap();
        assert!(
            simulator
                .execute(request)
                .await
                .unwrap()
                .status()
                .is_success()
        );
    }
    (client, id, name)
}

#[tokio::test]
async fn simulator_client_file_listing() {
    let (client, bucket, _) = seeded_client().await;
    let rows: Vec<_> = client
        .files()
        .list_names(&bucket, ListOptions::default())
        .unwrap()
        .collect()
        .await;
    assert_eq!(rows.len(), 1);
    match rows.into_iter().next().unwrap().unwrap() {
        FileEntry::File(file) => assert_eq!(file.file_name, "dir/file.txt"),
        _ => panic!("expected a file"),
    }
}

#[tokio::test]
async fn simulator_client_file_metadata() {
    let (client, bucket, _) = seeded_client().await;
    let info = client
        .files()
        .info_by_name(&bucket, "dir/file.txt")
        .await
        .unwrap();
    assert_eq!(info.version.file_name, "dir/file.txt");
    assert_eq!(info.version.content_length, 3);
    assert_eq!(info.version.content_type, "text/plain");
    assert!(
        client
            .files()
            .info_by_name(&bucket, "dir/file")
            .await
            .unwrap_err()
            .is_not_found()
    );
}

#[tokio::test]
async fn simulator_client_file_download() {
    let (client, _, bucket) = seeded_client().await;
    let mut reader = client
        .files()
        .download_content(&bucket, "dir/file.txt", DownloadOptions::default())
        .await
        .unwrap();
    let mut result = Vec::new();
    while let Some(chunk) = reader.next().await {
        result.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(result, b"abc");
    assert_eq!(reader.verification(), Verification::Verified);
    let mut ranged = client
        .files()
        .download_content(
            &bucket,
            "dir/file.txt",
            DownloadOptions::default().with_range(1, 10),
        )
        .await
        .unwrap();
    let mut partial = Vec::new();
    while let Some(chunk) = ranged.next().await {
        partial.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(partial, b"bc");
    assert_eq!(ranged.verification(), Verification::Unavailable);
}
