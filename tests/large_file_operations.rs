#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]

use b2_sdk::transport::Simulator;
use b2_sdk::types::{BucketId, FileId};
use b2_sdk::{Client, ClientOptions};
use bytes::Bytes;
use std::sync::Arc;

async fn setup() -> (Client, Simulator, BucketId) {
    let sim = Simulator::new();
    let bucket = sim.seed("large-operations");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .transport(Arc::new(sim.clone()))
            .api_base("http://b2sim.invalid")
            .danger_accept_any_host(),
    )
    .await
    .unwrap();
    (client, sim, bucket)
}

async fn start(client: &Client, bucket: &BucketId) -> FileId {
    let response = client.send_api("b2_start_large_file", Bytes::from(
        serde_json::json!({"bucketId":bucket,"fileName":"unfinished","contentType":"b2/x-auto"}).to_string()
    )).await.unwrap();
    assert!(response.status().is_success());
    let body: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    FileId::new(body["fileId"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn cancel_large_file_removes_unfinished_upload() {
    let (client, sim, bucket) = setup().await;
    let id = start(&client, &bucket).await;
    client.files().cancel_large_file(&id).await.unwrap();
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    let response = client
        .send_api(
            "b2_list_parts",
            Bytes::from(serde_json::json!({"fileId":id}).to_string()),
        )
        .await
        .unwrap();
    assert!(!response.status().is_success());
}

#[tokio::test]
async fn list_unfinished_large_files_follows_pages() {
    use b2_sdk::files::ListUnfinishedOptions;
    use futures_util::TryStreamExt;
    let (client, sim, bucket) = setup().await;
    let first = start(&client, &bucket).await;
    let second = start(&client, &bucket).await;
    let files: Vec<_> = client
        .files()
        .list_unfinished_large_files(&bucket, ListUnfinishedOptions::default().page_size(1))
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].file_id, first);
    assert_eq!(files[1].file_id, second);
    assert_eq!(sim.calls().get("b2_list_unfinished_large_files"), Some(&2));
}

#[tokio::test]
async fn list_parts_reads_an_unfinished_upload() {
    use b2_sdk::files::ListPartsOptions;
    use futures_util::TryStreamExt;
    let (client, sim, bucket) = setup().await;
    let id = start(&client, &bucket).await;
    let parts: Vec<_> = client
        .files()
        .list_parts(&id, ListPartsOptions::default())
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert!(parts.is_empty());
    assert_eq!(sim.calls().get("b2_list_parts"), Some(&1));
    client.files().cancel_large_file(&id).await.unwrap();
    let result: Result<Vec<_>, _> = client
        .files()
        .list_parts(&id, ListPartsOptions::default())
        .unwrap()
        .try_collect()
        .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn list_parts_follows_pages_and_returns_part_metadata() {
    use b2_sdk::files::ListPartsOptions;
    use b2_sdk::transport::HttpTransport;
    use futures_util::TryStreamExt;
    let (client, sim, bucket) = setup().await;
    let id = start(&client, &bucket).await;
    let url = client
        .send_api(
            "b2_get_upload_part_url",
            Bytes::from(serde_json::json!({"fileId":id}).to_string()),
        )
        .await
        .unwrap();
    let url: serde_json::Value = serde_json::from_slice(url.body()).unwrap();
    for number in [1, 2] {
        let request = http::Request::builder()
            .method("POST")
            .uri(url["uploadUrl"].as_str().unwrap())
            .header("authorization", url["authorizationToken"].as_str().unwrap())
            .header("x-bz-part-number", number.to_string())
            .header(
                "x-bz-content-sha1",
                "a9993e364706816aba3e25717850c26c9cd0d89d",
            )
            .body(Bytes::from_static(b"abc"))
            .unwrap();
        assert!(sim.execute(request).await.unwrap().status().is_success());
    }
    let parts: Vec<_> = client
        .files()
        .list_parts(&id, ListPartsOptions::default().page_size(1))
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(
        parts
            .iter()
            .map(|p| (p.part_number, p.content_length))
            .collect::<Vec<_>>(),
        [(1, 3), (2, 3)]
    );
    assert!(
        parts.iter().all(
            |p| p.file_id == id && p.content_sha1 == "a9993e364706816aba3e25717850c26c9cd0d89d"
        )
    );
    assert_eq!(sim.calls().get("b2_list_parts"), Some(&2));
}
