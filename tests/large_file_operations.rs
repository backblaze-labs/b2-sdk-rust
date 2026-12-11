#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]

use b2_sdk::{Client, ClientOptions};
use b2_sdk::transport::Simulator;
use b2_sdk::types::{BucketId, FileId};
use bytes::Bytes;
use std::sync::Arc;

async fn setup() -> (Client, Simulator, BucketId) {
    let sim = Simulator::new();
    let bucket = sim.seed("large-operations");
    let client = Client::new("id", "simulator-key", ClientOptions::new()
        .transport(Arc::new(sim.clone())).api_base("http://b2sim.invalid")
        .danger_accept_any_host()).await.unwrap();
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
    let response = client.send_api("b2_list_parts", Bytes::from(
        serde_json::json!({"fileId":id}).to_string()
    )).await.unwrap();
    assert!(!response.status().is_success());
}

#[tokio::test]
async fn list_unfinished_large_files_follows_pages() {
    use b2_sdk::files::ListUnfinishedOptions;
    use futures_util::TryStreamExt;
    let (client, sim, bucket) = setup().await;
    let first = start(&client, &bucket).await;
    let second = start(&client, &bucket).await;
    let files: Vec<_> = client.files()
        .list_unfinished_large_files(&bucket, ListUnfinishedOptions::default().page_size(1))
        .unwrap().try_collect().await.unwrap();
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
    let parts: Vec<_> = client.files().list_parts(&id, ListPartsOptions::default())
        .unwrap().try_collect().await.unwrap();
    assert!(parts.is_empty());
    assert_eq!(sim.calls().get("b2_list_parts"), Some(&1));
    client.files().cancel_large_file(&id).await.unwrap();
    let result: Result<Vec<_>, _> = client.files().list_parts(&id, ListPartsOptions::default())
        .unwrap().try_collect().await;
    assert!(result.is_err());
}
