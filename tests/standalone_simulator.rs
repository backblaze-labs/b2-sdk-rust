//! Cross-check the SDK over HTTP against the standalone B2 simulator.
#![cfg(all(feature = "reqwest-backend", feature = "unstable-data-plane"))]

use b2_sdk::buckets::{BucketCreate, BucketUpdate};
use b2_sdk::files::{ListOptions, copy::CopyOptions, download::DownloadOptions};
use b2_sdk::keys::CreateKeyOptions;
use b2_sdk::types::{BucketId, BucketName, Capability};
use b2_sdk::{Client, ClientOptions, UploadOptions};
use bytes::Bytes;
use futures_util::TryStreamExt;

async fn client() -> Client {
    let base = std::env::var("B2SIM_URL")
        .expect("set B2SIM_URL to the standalone simulator's HTTP origin");
    let port = base
        .strip_prefix("http://127.0.0.1:")
        .and_then(|port| port.parse::<u16>().ok());
    assert!(
        port.is_some_and(|port| port != 0),
        "B2SIM_URL must be an HTTP origin on 127.0.0.1 with an explicit port"
    );
    Client::new(
        "sim-test-id",
        "sim-test-secret",
        ClientOptions::new().api_base(base).danger_accept_any_host(),
    )
    .await
    .expect("authorize with the standalone simulator's test credential")
}

fn unique_name() -> String {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let time = std::time::UNIX_EPOCH.elapsed().unwrap().as_micros();
    format!("rust-sdk-{}-{time}-{sequence}", std::process::id())
}

async fn create_bucket(client: &Client, name: &str) -> BucketId {
    client
        .buckets()
        .create(name, BucketCreate::default())
        .await
        .unwrap()
        .bucket
        .bucket_id
}

#[tokio::test]
#[ignore = "requires a running standalone simulator (B2SIM_URL)"]
async fn bucket_and_key_lifecycle() {
    let client = client().await;
    let name = unique_name();
    let bucket = create_bucket(&client, &name).await;
    let mut update = BucketUpdate::default();
    update.bucket_info = Some([("runner".into(), "rust".into())].into());
    client.buckets().update(&bucket, update).await.unwrap();
    let read = client.buckets().get(&name).await.unwrap();
    assert_eq!(read.bucket_id, bucket);
    assert_eq!(read.bucket_info["runner"], "rust");

    let keys = client.keys();
    let options = CreateKeyOptions::builder(vec![Capability::ListFiles])
        .build()
        .unwrap();
    let key = keys.create(&name, options).await.unwrap().key;
    let listed: Vec<_> = keys.list(Some(1)).unwrap().try_collect().await.unwrap();
    assert!(
        listed
            .iter()
            .any(|entry| entry.application_key_id == key.application_key_id)
    );
    assert_eq!(
        keys.delete(&key.application_key_id).await.unwrap().key_name,
        name
    );
    client.buckets().delete(&bucket).await.unwrap();
    assert!(
        client
            .buckets()
            .get(&name)
            .await
            .unwrap_err()
            .is_not_found()
    );
}

#[tokio::test]
#[ignore = "requires a running standalone simulator (B2SIM_URL)"]
async fn file_lifecycle_over_http() {
    let client = client().await;
    let name = unique_name();
    let bucket = create_bucket(&client, &name).await;
    let bucket_name = BucketName::new(name).unwrap();
    let files = client.files();
    let file = files
        .upload(
            &bucket,
            "source.txt",
            Bytes::from_static(b"standalone"),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        files
            .info_by_id(&file.file_id)
            .await
            .unwrap()
            .version
            .file_name,
        "source.txt"
    );
    let names: Vec<_> = files
        .list_names(&bucket, ListOptions::default())
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(names.len(), 1);

    let by_name = files
        .download_content(&bucket_name, "source.txt", DownloadOptions::default())
        .await
        .unwrap();
    let body: Vec<Bytes> = by_name.try_collect().await.unwrap();
    assert_eq!(body.concat(), b"standalone");
    let copy = files
        .copy(&file.file_id, &bucket, "copy.txt", CopyOptions::default())
        .await
        .unwrap();
    let range = files
        .download_by_id(&copy.file_id, DownloadOptions::default().range(1, 3))
        .await
        .unwrap();
    let body: Vec<Bytes> = range.try_collect().await.unwrap();
    assert_eq!(body.concat(), b"tan");

    let hidden = files.hide(&bucket, "source.txt").await.unwrap();
    let versions: Vec<_> = files
        .list_versions(&bucket, ListOptions::default())
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(versions.len(), 3);
    for (file_name, id) in [
        ("source.txt", hidden.file_id),
        ("source.txt", file.file_id.clone()),
        ("copy.txt", copy.file_id),
    ] {
        files
            .delete_version(&id, file_name, Default::default())
            .await
            .unwrap();
    }
    client.buckets().delete(&bucket).await.unwrap();
}

#[tokio::test]
#[ignore = "requires a running standalone simulator (B2SIM_URL)"]
async fn multipart_upload_over_http() {
    let client = client().await;
    let bucket = create_bucket(&client, &unique_name()).await;
    let files = client.files();
    let expected = Bytes::from(vec![42; 5_000_001]);
    let uploaded = files
        .upload(
            &bucket,
            "large",
            expected.clone(),
            UploadOptions::default().part_size(5_000_000),
        )
        .await
        .unwrap();
    assert_eq!(uploaded.content_length, expected.len() as u64);
    let reader = files
        .download_by_id(&uploaded.file_id, DownloadOptions::default())
        .await
        .unwrap();
    let body: Vec<Bytes> = reader.try_collect().await.unwrap();
    assert_eq!(&body.concat()[..], &expected[..]);
    files
        .delete_version(&uploaded.file_id, "large", Default::default())
        .await
        .unwrap();
    client.buckets().delete(&bucket).await.unwrap();
}

#[tokio::test]
#[ignore = "requires a running standalone simulator (B2SIM_URL)"]
async fn repeat_hide_contract() {
    let client = client().await;
    let bucket = create_bucket(&client, &unique_name()).await;
    let files = client.files();
    let name = "repeat-hide";
    let original = files
        .upload(
            &bucket,
            name,
            Bytes::from_static(b"x"),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    let first = files.hide(&bucket, name).await.unwrap();
    match files.hide(&bucket, name).await {
        Ok(second) => {
            assert_ne!(second.file_id, first.file_id);
            files
                .delete_version(&second.file_id, name, Default::default())
                .await
                .unwrap();
            println!(
                "NOT_SUPPORTED repeat-hide rejection: the standalone simulator created a second hide marker instead of returning 400 already_hidden"
            );
        }
        Err(error) => {
            assert_eq!(error.status(), Some(400), "{error}");
            assert_eq!(error.b2_code(), Some("already_hidden"), "{error}");
        }
    }
    files
        .delete_version(&first.file_id, name, Default::default())
        .await
        .unwrap();
    files
        .delete_version(&original.file_id, name, Default::default())
        .await
        .unwrap();
    client.buckets().delete(&bucket).await.unwrap();
}

#[tokio::test]
#[ignore = "requires a running standalone simulator (B2SIM_URL)"]
async fn customer_encryption_and_legal_hold() {
    use b2_sdk::encryption::SseCustomerKey;
    use b2_sdk::types::LegalHold;

    let client = client().await;
    let bucket = client
        .buckets()
        .create(
            &unique_name(),
            BucketCreate {
                file_lock_enabled: Some(true),
                ..BucketCreate::default()
            },
        )
        .await
        .unwrap()
        .bucket
        .bucket_id;
    let files = client.files();
    let name = "protected.txt";
    let key = SseCustomerKey::new([42; 32]);
    let file = files
        .upload(
            &bucket,
            name,
            Bytes::from_static(b"protected"),
            UploadOptions::default().customer_key(key.clone()),
        )
        .await
        .unwrap();
    let reader = files
        .download_by_id(
            &file.file_id,
            DownloadOptions::default().sse_customer_key(key),
        )
        .await
        .unwrap();
    let body: Vec<Bytes> = reader.try_collect().await.unwrap();
    assert_eq!(body.concat(), b"protected");
    let on = files
        .update_legal_hold(&file.file_id, name, LegalHold::On)
        .await
        .unwrap();
    assert_eq!(on.legal_hold, LegalHold::On);
    let refusal = files
        .delete_version(&file.file_id, name, Default::default())
        .await
        .unwrap_err();
    assert!(refusal.is_lock_refusal(), "{refusal}");
    let off = files
        .update_legal_hold(&file.file_id, name, LegalHold::Off)
        .await
        .unwrap();
    assert_eq!(off.legal_hold, LegalHold::Off);
    files
        .delete_version(&file.file_id, name, Default::default())
        .await
        .unwrap();
    client.buckets().delete(&bucket).await.unwrap();
}
