#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]

use b2_sdk::sync::{SyncOptions, sync};
use b2_sdk::transport::Simulator;
use b2_sdk::{Client, ClientOptions};
use std::sync::Arc;

#[tokio::test]
async fn zero_concurrency_is_rejected_before_local_or_remote_io() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-options");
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
    let nonexistent = std::path::Path::new("/b2-sync-test-does-not-exist");
    let error = sync(
        &client,
        &bucket,
        "prefix",
        nonexistent,
        SyncOptions::default().with_concurrency(0),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(error.to_string().contains("concurrency"));
    assert_eq!(sim.calls(), calls);
}

#[tokio::test]
async fn sync_uploads_new_files_then_skips_identical_without_deleting_cloud_only() {
    use b2_sdk::UploadOptions;
    use bytes::Bytes;
    let sim = Simulator::new();
    let bucket = sim.seed("sync-upload");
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
    client
        .files()
        .upload(
            &bucket,
            "prefix/cloud-only",
            Bytes::from_static(b"keep"),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("nested")).unwrap();
    std::fs::write(root.path().join("nested/two"), b"second").unwrap();
    std::fs::write(root.path().join("one"), b"first").unwrap();
    let result = sync(
        &client,
        &bucket,
        "prefix",
        root.path(),
        SyncOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(result.uploaded(), &["nested/two", "one"]);
    assert!(result.unverified().is_empty());
    assert_eq!(result.bytes_uploaded(), 11);
    let calls = sim.calls();
    let result = sync(
        &client,
        &bucket,
        "prefix",
        root.path(),
        SyncOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(result.skipped(), &["nested/two", "one"]);
    assert_eq!(result.bytes_uploaded(), 0);
    assert_eq!(
        sim.calls().get("b2_upload_file"),
        calls.get("b2_upload_file")
    );
    assert_eq!(sim.calls().get("b2_delete_file_version"), None);
    assert_eq!(sim.calls().get("b2_hide_file"), None);
    assert_eq!(sim.calls().get("b2_get_file_info"), None);
    use futures_util::StreamExt;
    let uploaded = client
        .files()
        .info_by_name(&bucket, "prefix/one")
        .await
        .unwrap();
    let mut reader = client
        .files()
        .download_by_id(
            &uploaded.version.file_id,
            b2_sdk::files::download::DownloadOptions::default(),
        )
        .await
        .unwrap();
    let mut actual = Vec::new();
    while let Some(chunk) = reader.next().await {
        actual.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(actual, b"first");
    let cloud = client
        .files()
        .info_by_name(&bucket, "prefix/cloud-only")
        .await
        .unwrap();
    assert_eq!(cloud.version.content_length, 4);
}

#[derive(Debug)]
struct UnverifiedListing {
    sim: Simulator,
    listed_digest: Option<&'static str>,
}
impl b2_sdk::transport::HttpTransport for UnverifiedListing {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        let is_listing = request.uri().path().ends_with("b2_list_file_names");
        Box::pin(async move {
            let mut response =
                b2_sdk::transport::HttpTransport::execute(&self.sim, request).await?;
            if is_listing && response.status().is_success() {
                let mut page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
                for file in page["files"].as_array_mut().unwrap() {
                    if file["fileName"] == "prefix/a" {
                        let digest = self
                            .listed_digest
                            .unwrap_or(file["contentSha1"].as_str().unwrap());
                        if digest == "hex_digits_at_end" {
                            file["contentSha1"] = digest.into();
                            file["fileInfo"]["large_file_sha1"] =
                                "a9993e364706816aba3e25717850c26c9cd0d89d".into();
                        } else {
                            file["contentSha1"] = format!("unverified:{digest}").into();
                        }
                    }
                }
                *response.body_mut() = bytes::Bytes::from(page.to_string());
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
        b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request)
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
}

#[tokio::test]
async fn sync_reuploads_with_unverified_list_checksum_and_continues_other_files() {
    use b2_sdk::sync::Comparator;
    let sim = Simulator::new();
    let bucket = sim.seed("sync-unverified");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(UnverifiedListing {
                sim: sim.clone(),
                listed_digest: Some("a9993e364706816aba3e25717850c26c9cd0d89d"),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    client
        .files()
        .upload(
            &bucket,
            "prefix/a",
            bytes::Bytes::from_static(b"xyz"),
            b2_sdk::UploadOptions::default(),
        )
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), b"abc").unwrap();
    std::fs::write(root.path().join("b"), b"new").unwrap();
    let result = sync(
        &client,
        &bucket,
        "prefix",
        root.path(),
        SyncOptions::default().with_compare(Comparator::Sha1),
    )
    .await
    .unwrap();
    assert!(result.skipped().is_empty());
    assert_eq!(result.uploaded(), &["a", "b"]);
    assert_eq!(result.bytes_uploaded(), 6);
}

#[tokio::test]
async fn sync_reuploads_hex_digits_at_end_with_matching_metadata() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-marker");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(UnverifiedListing {
                sim: sim.clone(),
                listed_digest: Some("hex_digits_at_end"),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    client
        .files()
        .upload(
            &bucket,
            "prefix/a",
            bytes::Bytes::from_static(b"xyz"),
            b2_sdk::UploadOptions::default(),
        )
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), b"abc").unwrap();
    let result = sync(
        &client,
        &bucket,
        "prefix",
        root.path(),
        SyncOptions::default().with_compare(b2_sdk::sync::Comparator::Sha1),
    )
    .await
    .unwrap();
    assert_eq!(result.uploaded(), &["a"]);
    assert!(result.skipped().is_empty());
}

#[tokio::test]
async fn sha1_sync_reuploads_when_unverified_digest_matches_but_length_differs() {
    use b2_sdk::sync::Comparator;
    use futures_util::StreamExt;

    let sim = Simulator::new();
    let bucket = sim.seed("sync-unverified-length");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(UnverifiedListing {
                sim: sim.clone(),
                listed_digest: Some("a9993e364706816aba3e25717850c26c9cd0d89d"),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    client
        .files()
        .upload(
            &bucket,
            "prefix/a",
            bytes::Bytes::from_static(b"x"),
            b2_sdk::UploadOptions::default(),
        )
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), b"abc").unwrap();

    let result = sync(
        &client,
        &bucket,
        "prefix",
        root.path(),
        SyncOptions::default().with_compare(Comparator::Sha1),
    )
    .await
    .unwrap();

    assert_eq!(result.uploaded(), &["a"]);
    assert!(result.skipped().is_empty());
    assert_eq!(result.bytes_uploaded(), 3);
    let current = client
        .files()
        .info_by_name(&bucket, "prefix/a")
        .await
        .unwrap();
    assert_eq!(current.version.content_length, 3);
    let mut reader = client
        .files()
        .download_by_id(
            &current.version.file_id,
            b2_sdk::files::download::DownloadOptions::default(),
        )
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(bytes, b"abc");
}

#[derive(Debug)]
struct StallSecondUpload {
    sim: Simulator,
    started: Arc<tokio::sync::Notify>,
}
impl b2_sdk::transport::HttpTransport for StallSecondUpload {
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
        let second = request
            .headers()
            .get("x-bz-file-name")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|h| h.ends_with("two"));
        if second {
            self.started.notify_one();
            Box::pin(std::future::pending())
        } else {
            b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request)
        }
    }
}

#[tokio::test]
async fn sync_cancellation_returns_partial_result_and_excludes_cancelled_file() {
    use b2_sdk::sync::SyncCancellation;
    let sim = Simulator::new();
    let bucket = sim.seed("sync-cancel");
    let started = Arc::new(tokio::sync::Notify::new());
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(StallSecondUpload {
                sim: sim.clone(),
                started: started.clone(),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("one"), b"one").unwrap();
    std::fs::write(root.path().join("two"), b"two").unwrap();
    let path = root.path().to_owned();
    let token = SyncCancellation::new();
    let options = SyncOptions::default()
        .with_concurrency(1)
        .with_cancellation(token.clone());
    let job = tokio::spawn(async move { sync(&client, &bucket, "", &path, options).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    token.cancel();
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Cancelled);
    assert_eq!(error.result().uploaded(), &["one"]);
    assert!(error.result().failed().is_empty());
    assert_eq!(error.result().bytes_uploaded(), 3);
}

#[derive(Debug)]
struct PauseParts {
    sim: Simulator,
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Semaphore>,
}
impl b2_sdk::transport::HttpTransport for PauseParts {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        let auth = request.uri().path().ends_with("b2_authorize_account");
        Box::pin(async move {
            let mut response =
                b2_sdk::transport::HttpTransport::execute(&self.sim, request).await?;
            if auth && response.status().is_success() {
                let mut value: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
                value["apiInfo"]["storageApi"]["recommendedPartSize"] =
                    serde_json::json!(5_000_000);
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
        let part = request.uri().path().starts_with("/upload/part/");
        if !part {
            return b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request);
        }
        self.started.notify_one();
        Box::pin(async move {
            self.release.acquire().await.unwrap().forget();
            b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request).await
        })
    }
}

#[tokio::test]
async fn changed_multipart_source_is_cancelled_without_finishing_or_replacing_destination() {
    use std::io::{Seek, SeekFrom, Write};
    let sim = Simulator::new();
    let bucket = sim.seed("sync-multipart-change");
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(PauseParts {
                sim: sim.clone(),
                started: started.clone(),
                release: release.clone(),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let old = client
        .files()
        .upload(
            &bucket,
            "target",
            bytes::Bytes::from_static(b"original"),
            b2_sdk::UploadOptions::default(),
        )
        .await
        .unwrap();
    let old_id = old.file_id.clone();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("target");
    std::fs::write(&path, vec![b'x'; 25_000_001]).unwrap();
    let directory = root.path().to_owned();
    let client2 = client.clone();
    let bucket2 = bucket.clone();
    let job = tokio::spawn(async move {
        sync(
            &client2,
            &bucket2,
            "",
            &directory,
            SyncOptions::default().with_compare(b2_sdk::sync::Comparator::Sha1),
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(30), started.notified())
        .await
        .unwrap();
    let mut source = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    source.seek(SeekFrom::Start(22_000_000)).unwrap();
    source.write_all(b"changed").unwrap();
    source.sync_all().unwrap();
    release.add_permits(8);
    let error = tokio::time::timeout(std::time::Duration::from_secs(30), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::PartialFailure);
    assert_eq!(error.result().failed().len(), 1);
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    let current = client
        .files()
        .info_by_name(&bucket, "target")
        .await
        .unwrap();
    assert_eq!(current.version.file_id, old_id);
    assert_eq!(current.version.content_length, 8);
}

#[tokio::test]
async fn dry_run_makes_no_write_calls_and_reports_planned_files() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-dry-run");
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
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), b"abc").unwrap();
    sync(&client, &bucket, "", root.path(), SyncOptions::default())
        .await
        .unwrap();
    std::fs::write(root.path().join("b"), b"new").unwrap();
    let before = sim.calls();
    let result = sync(
        &client,
        &bucket,
        "",
        root.path(),
        SyncOptions::default()
            .with_compare(b2_sdk::sync::Comparator::Sha1)
            .with_dry_run(true),
    )
    .await
    .unwrap();
    assert_eq!(result.uploaded(), &["b"]);
    assert_eq!(result.skipped(), &["a"]);
    assert_eq!(result.bytes_uploaded(), 0);
    for name in [
        "b2_get_upload_url",
        "b2_upload_file",
        "b2_start_large_file",
        "b2_delete_file_version",
        "b2_hide_file",
    ] {
        assert_eq!(
            sim.calls().get(name),
            before.get(name),
            "unexpected write {name}"
        );
    }
}

#[tokio::test]
async fn malformed_remote_mtime_fails_only_that_file() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-partial");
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
    let old = client
        .files()
        .upload(
            &bucket,
            "a",
            bytes::Bytes::from_static(b"old"),
            b2_sdk::UploadOptions::default()
                .with_file_info("src_last_modified_millis", "not-a-number"),
        )
        .await
        .unwrap();
    let old_id = old.file_id.clone();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), b"new").unwrap();
    std::fs::write(root.path().join("b"), b"ok").unwrap();
    let error = sync(&client, &bucket, "", root.path(), SyncOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::PartialFailure);
    assert_eq!(error.result().failed().len(), 1);
    assert_eq!(error.result().failed()[0].path(), std::path::Path::new("a"));
    assert_eq!(error.result().uploaded(), &["b"]);
    assert_eq!(
        client
            .files()
            .info_by_name(&bucket, "a")
            .await
            .unwrap()
            .version
            .file_id,
        old_id
    );
}

#[tokio::test]
async fn listing_error_aborts_before_uploads() {
    use b2_sdk::transport::ScriptedFailure;
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_list_file_names",
        1,
        400,
        "bad_request",
        "scripted",
    )]);
    let bucket = sim.seed("sync-list-error");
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
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), b"new").unwrap();
    let error = sync(&client, &bucket, "", root.path(), SyncOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Api);
    assert_eq!(error.error().status(), Some(400));
    assert!(error.result().uploaded().is_empty());
    assert_eq!(sim.calls().get("b2_get_upload_url"), None);
    assert_eq!(sim.calls().get("b2_start_large_file"), None);
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_root_is_followed_but_inner_symlinks_are_ignored() {
    use std::os::unix::fs::symlink;
    let sim = Simulator::new();
    let bucket = sim.seed("sync-symlinks");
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
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    let outside = root.path().join("outside");
    std::fs::create_dir(&source).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(source.join("local"), b"ok").unwrap();
    std::fs::write(outside.join("private"), b"outside").unwrap();
    symlink(&outside, source.join("outside-link")).unwrap();
    symlink(source.join("local"), source.join("file-link")).unwrap();
    let root_link = root.path().join("root-link");
    symlink(&source, &root_link).unwrap();
    let result = sync(&client, &bucket, "", &root_link, SyncOptions::default())
        .await
        .unwrap();
    assert_eq!(result.uploaded(), &["local"]);
    assert_eq!(sim.calls().get("b2_upload_file"), Some(&1));
}

#[tokio::test]
async fn file_root_is_rejected_before_destination_listing() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-root-file");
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
    let before = sim.calls();
    let root = tempfile::NamedTempFile::new().unwrap();
    let error = sync(&client, &bucket, "", root.path(), SyncOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert_eq!(sim.calls(), before);
}

#[tokio::test]
async fn overlong_remote_name_is_failed_without_uploading() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-long-name");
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
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("x".repeat(200)), b"data").unwrap();
    let error = sync(
        &client,
        &bucket,
        &"p".repeat(900),
        root.path(),
        SyncOptions::default().with_dry_run(true),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::PartialFailure);
    assert_eq!(error.result().failed().len(), 1);
    assert!(error.result().uploaded().is_empty());
    assert_eq!(sim.calls().get("b2_upload_file"), None);
}

#[derive(Debug)]
struct CountConcurrentUploads {
    sim: Simulator,
    active: std::sync::atomic::AtomicUsize,
    peak: std::sync::atomic::AtomicUsize,
    started: tokio::sync::Semaphore,
    release: tokio::sync::Semaphore,
}
impl b2_sdk::transport::HttpTransport for CountConcurrentUploads {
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
        Box::pin(async move {
            use std::sync::atomic::Ordering;
            let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now, Ordering::SeqCst);
            self.started.add_permits(1);
            self.release.acquire().await.unwrap().forget();
            let result = b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request).await;
            self.active.fetch_sub(1, Ordering::SeqCst);
            result
        })
    }
}

#[tokio::test]
async fn sync_upload_concurrency_is_bounded() {
    use std::sync::atomic::Ordering;
    let sim = Simulator::new();
    let bucket = sim.seed("sync-concurrency");
    let transport = Arc::new(CountConcurrentUploads {
        sim: sim.clone(),
        active: 0.into(),
        peak: 0.into(),
        started: tokio::sync::Semaphore::new(0),
        release: tokio::sync::Semaphore::new(0),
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
    let root = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c"] {
        std::fs::write(root.path().join(name), b"data").unwrap();
    }
    let path = root.path().to_owned();
    let job = tokio::spawn(async move {
        sync(
            &client,
            &bucket,
            "",
            &path,
            SyncOptions::default().with_concurrency(2),
        )
        .await
    });
    let permit = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        transport.started.acquire_many(2),
    )
    .await
    .unwrap()
    .unwrap();
    permit.forget();
    assert_eq!(transport.active.load(Ordering::SeqCst), 2);
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(100),
            transport.started.acquire()
        )
        .await
        .is_err()
    );
    transport.release.add_permits(3);
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(result.uploaded(), &["a", "b", "c"]);
    assert_eq!(transport.peak.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn individual_upload_failure_does_not_stop_other_files() {
    use b2_sdk::transport::ScriptedFailure;
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_upload_file",
        1,
        400,
        "bad_request",
        "scripted",
    )]);
    let bucket = sim.seed("sync-upload-error");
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
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), b"first").unwrap();
    std::fs::write(root.path().join("b"), b"second").unwrap();
    let error = sync(
        &client,
        &bucket,
        "",
        root.path(),
        SyncOptions::default().with_concurrency(1),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::PartialFailure);
    assert_eq!(error.result().failed().len(), 1);
    assert_eq!(error.result().failed()[0].path(), std::path::Path::new("a"));
    assert_eq!(error.result().failed()[0].error().status(), Some(400));
    assert_eq!(error.result().uploaded(), &["b"]);
    assert_eq!(error.result().bytes_uploaded(), 6);
}

#[tokio::test]
async fn conflicting_options_fail_before_any_local_or_remote_io() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-conflict");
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
    let before = sim.calls();
    for options in [
        SyncOptions::default()
            .with_concurrency(2)
            .with_concurrency(3),
        SyncOptions::default()
            .with_compare(b2_sdk::sync::Comparator::Size)
            .with_compare(b2_sdk::sync::Comparator::Sha1),
    ] {
        let error = sync(
            &client,
            &bucket,
            "",
            std::path::Path::new("/nonexistent-sync-root"),
            options,
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
        assert_eq!(sim.calls(), before);
    }
}

async fn assert_multipart_sync_cleanup(drop_future: bool) {
    use b2_sdk::sync::SyncCancellation;
    let sim = Simulator::new();
    let bucket = sim.seed("sync-multipart-cancel");
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(PauseParts {
                sim: sim.clone(),
                started: started.clone(),
                release,
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("large"), vec![42; 5_000_001]).unwrap();
    let path = root.path().to_owned();
    let token = SyncCancellation::new();
    let options = SyncOptions::default().with_cancellation(token.clone());
    let job = tokio::spawn(async move { sync(&client, &bucket, "", &path, options).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), started.notified())
        .await
        .unwrap();
    if drop_future {
        job.abort();
        assert!(job.await.unwrap_err().is_cancelled());
    } else {
        token.cancel();
        let error = tokio::time::timeout(std::time::Duration::from_secs(10), job)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::Cancelled);
        assert!(error.result().failed().is_empty());
    }
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if sim.calls().get("b2_cancel_large_file") == Some(&1) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[tokio::test]
async fn sync_cancellation_cleans_up_started_multipart() {
    assert_multipart_sync_cleanup(false).await;
}

#[tokio::test]
async fn sync_drop_cleans_up_started_multipart() {
    assert_multipart_sync_cleanup(true).await;
}

#[tokio::test]
async fn comparison_modes_and_remote_newer_overwrite() {
    use b2_sdk::sync::Comparator;
    let sim = Simulator::new();
    let bucket = sim.seed("sync-comparisons");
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
    client
        .files()
        .upload(
            &bucket,
            "a",
            bytes::Bytes::from_static(b"other"),
            b2_sdk::UploadOptions::default()
                .with_file_info("src_last_modified_millis", "4102444800000"),
        )
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), b"local").unwrap();
    for mode in [Comparator::Size, Comparator::None] {
        let result = sync(
            &client,
            &bucket,
            "",
            root.path(),
            SyncOptions::default().with_compare(mode),
        )
        .await
        .unwrap();
        assert_eq!(result.skipped(), &["a"]);
    }
    let result = sync(
        &client,
        &bucket,
        "",
        root.path(),
        SyncOptions::default().with_compare(Comparator::Sha1),
    )
    .await
    .unwrap();
    assert_eq!(result.uploaded(), &["a"]);
    client
        .files()
        .upload(
            &bucket,
            "a",
            bytes::Bytes::from_static(b"newer"),
            b2_sdk::UploadOptions::default()
                .with_file_info("src_last_modified_millis", "4102444800000"),
        )
        .await
        .unwrap();
    let result = sync(&client, &bucket, "", root.path(), SyncOptions::default())
        .await
        .unwrap();
    assert_eq!(result.uploaded(), &["a"]);
    let current = client.files().info_by_name(&bucket, "a").await.unwrap();
    let mut reader = client
        .files()
        .download_by_id(
            &current.version.file_id,
            b2_sdk::files::download::DownloadOptions::default(),
        )
        .await
        .unwrap();
    use futures_util::StreamExt;
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(bytes, b"local");
}

#[tokio::test]
async fn sync_uploads_empty_files() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-empty-file");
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
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("empty"), b"").unwrap();
    let result = sync(&client, &bucket, "", root.path(), SyncOptions::default())
        .await
        .unwrap();
    assert_eq!(result.uploaded(), &["empty"]);
    assert_eq!(result.bytes_uploaded(), 0);
    assert_eq!(
        client
            .files()
            .info_by_name(&bucket, "empty")
            .await
            .unwrap()
            .version
            .content_length,
        0
    );
}

#[derive(Debug)]
struct MalformedEntryListing(Simulator);
impl b2_sdk::transport::HttpTransport for MalformedEntryListing {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        let listing = request.uri().path().ends_with("b2_list_file_names");
        Box::pin(async move {
            let mut response = b2_sdk::transport::HttpTransport::execute(&self.0, request).await?;
            if listing && response.status().is_success() {
                let mut page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
                for file in page["files"].as_array_mut().unwrap() {
                    if file["fileName"] == "prefix/a" {
                        file["contentLength"] = serde_json::json!("not a length");
                    }
                }
                *response.body_mut() = bytes::Bytes::from(page.to_string());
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
async fn malformed_listed_file_is_isolated_without_blocking_other_uploads() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-malformed-list-entry");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(MalformedEntryListing(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let previous = client
        .files()
        .upload(
            &bucket,
            "prefix/a",
            bytes::Bytes::from_static(b"old"),
            b2_sdk::UploadOptions::default(),
        )
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), b"new").unwrap();
    std::fs::write(root.path().join("b"), b"ok").unwrap();
    let error = sync(
        &client,
        &bucket,
        "prefix",
        root.path(),
        SyncOptions::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::PartialFailure);
    assert_eq!(error.result().failed().len(), 1);
    assert_eq!(error.result().failed()[0].path(), std::path::Path::new("a"));
    assert_eq!(error.result().uploaded(), &["b"]);
    assert_eq!(sim.calls().get("b2_get_file_info"), None);
    assert_eq!(sim.calls().get("b2_upload_file"), Some(&2));
    assert_eq!(sim.calls().get("b2_delete_file_version"), None);
    let verifier = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let current = verifier
        .files()
        .info_by_name(&bucket, "prefix/a")
        .await
        .unwrap();
    assert_eq!(current.version.file_id, previous.file_id);
}

#[derive(Debug)]
struct PauseCleanup {
    inner: PauseParts,
    cleanup_started: Arc<tokio::sync::Notify>,
    cleanup_release: Arc<tokio::sync::Semaphore>,
}
impl b2_sdk::transport::HttpTransport for PauseCleanup {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        if request.uri().path().ends_with("b2_cancel_large_file") {
            self.cleanup_started.notify_one();
            Box::pin(async move {
                self.cleanup_release.acquire().await.unwrap().forget();
                b2_sdk::transport::HttpTransport::execute(&self.inner.sim, request).await
            })
        } else {
            b2_sdk::transport::HttpTransport::execute(&self.inner, request)
        }
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        b2_sdk::transport::HttpTransport::execute_upload(&self.inner, request)
    }
}

#[tokio::test]
async fn cooperative_cancellation_waits_for_multipart_cleanup() {
    use b2_sdk::sync::SyncCancellation;
    let sim = Simulator::new();
    let bucket = sim.seed("sync-await-cancel");
    let started = Arc::new(tokio::sync::Notify::new());
    let cleanup_started = Arc::new(tokio::sync::Notify::new());
    let cleanup_release = Arc::new(tokio::sync::Semaphore::new(0));
    let transport = PauseCleanup {
        inner: PauseParts {
            sim: sim.clone(),
            started: started.clone(),
            release: Arc::new(tokio::sync::Semaphore::new(0)),
        },
        cleanup_started: cleanup_started.clone(),
        cleanup_release: cleanup_release.clone(),
    };
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(transport))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("large"), vec![42; 5_000_001]).unwrap();
    let path = root.path().to_owned();
    let token = SyncCancellation::new();
    let options = SyncOptions::default().with_cancellation(token.clone());
    let job = tokio::spawn(async move { sync(&client, &bucket, "", &path, options).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), started.notified())
        .await
        .unwrap();
    token.cancel();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        cleanup_started.notified(),
    )
    .await
    .unwrap();
    assert!(
        !job.is_finished(),
        "sync returned before multipart cleanup completed"
    );
    cleanup_release.add_permits(1);
    let error = tokio::time::timeout(std::time::Duration::from_secs(10), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Cancelled);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[tokio::test]
async fn sync_uploads_new_and_changed_files() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-new-changed");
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
    let root = tempfile::tempdir().unwrap();
    for (name, data) in [
        ("a", b"same".as_slice()),
        ("b", b"changed".as_slice()),
        ("c", b"new".as_slice()),
    ] {
        std::fs::write(root.path().join(name), data).unwrap();
    }
    let millis = std::fs::metadata(root.path().join("a"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .to_string();
    client
        .files()
        .upload(
            &bucket,
            "a",
            bytes::Bytes::from_static(b"same"),
            b2_sdk::UploadOptions::default().with_file_info("src_last_modified_millis", millis),
        )
        .await
        .unwrap();
    client
        .files()
        .upload(
            &bucket,
            "b",
            bytes::Bytes::from_static(b"old"),
            b2_sdk::UploadOptions::default().with_file_info("src_last_modified_millis", "1"),
        )
        .await
        .unwrap();
    let result = sync(&client, &bucket, "", root.path(), SyncOptions::default())
        .await
        .unwrap();
    assert_eq!(result.skipped(), &["a"]);
    assert_eq!(result.uploaded(), &["b", "c"]);
    assert_eq!(result.bytes_uploaded(), 10);
}

#[tokio::test]
async fn large_file_checksum_from_listing_skips_matching_source() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-large-sha1");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(PauseParts {
                sim: sim.clone(),
                started: Arc::new(tokio::sync::Notify::new()),
                release: Arc::new(tokio::sync::Semaphore::new(10)),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("large"), vec![7; 5_000_001]).unwrap();
    let first = sync(
        &client,
        &bucket,
        "",
        root.path(),
        SyncOptions::default().with_compare(b2_sdk::sync::Comparator::Sha1),
    )
    .await
    .unwrap();
    assert_eq!(first.uploaded(), &["large"]);
    let info = client.files().info_by_name(&bucket, "large").await.unwrap();
    assert_eq!(info.version.content_sha1, b2_sdk::types::ContentSha1::None);
    assert_eq!(
        info.version.file_info.get("large_file_sha1").unwrap().len(),
        40
    );
    let starts = sim.calls().get("b2_start_large_file").copied();
    let second = sync(
        &client,
        &bucket,
        "",
        root.path(),
        SyncOptions::default().with_compare(b2_sdk::sync::Comparator::Sha1),
    )
    .await
    .unwrap();
    assert_eq!(second.skipped(), &["large"]);
    assert_eq!(sim.calls().get("b2_start_large_file").copied(), starts);
}

#[tokio::test]
async fn cancellation_reports_failed_multipart_cleanup() {
    use b2_sdk::sync::SyncCancellation;
    use b2_sdk::transport::ScriptedFailure;
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_cancel_large_file",
        1,
        400,
        "bad_request",
        "scripted",
    )]);
    let bucket = sim.seed("sync-cleanup-failure");
    let started = Arc::new(tokio::sync::Notify::new());
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(PauseParts {
                sim: sim.clone(),
                started: started.clone(),
                release: Arc::new(tokio::sync::Semaphore::new(0)),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("large"), vec![42; 5_000_001]).unwrap();
    let path = root.path().to_owned();
    let token = SyncCancellation::new();
    let options = SyncOptions::default().with_cancellation(token.clone());
    let job = tokio::spawn(async move { sync(&client, &bucket, "", &path, options).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), started.notified())
        .await
        .unwrap();
    token.cancel();
    let error = tokio::time::timeout(std::time::Duration::from_secs(10), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Cancelled);
    assert!(
        error.to_string().contains("cleanup"),
        "cleanup failure must be visible: {error}"
    );
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
}

#[tokio::test]
async fn modification_times_compare_at_millisecond_resolution() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-mtime-resolution");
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
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("file");
    std::fs::write(&path, b"abc").unwrap();
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    let base = std::time::UNIX_EPOCH
        + std::time::Duration::from_secs(1_700_000_000)
        + std::time::Duration::from_nanos(123_456_000);
    file.set_times(std::fs::FileTimes::new().set_modified(base))
        .unwrap();
    let first = file.metadata().unwrap().modified().unwrap();
    let millis = first
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    client
        .files()
        .upload(
            &bucket,
            "file",
            bytes::Bytes::from_static(b"abc"),
            b2_sdk::UploadOptions::default()
                .with_file_info("src_last_modified_millis", millis.to_string()),
        )
        .await
        .unwrap();
    file.set_times(
        std::fs::FileTimes::new().set_modified(base + std::time::Duration::from_nanos(1_000)),
    )
    .unwrap();
    let second = file.metadata().unwrap().modified().unwrap();
    assert_ne!(first, second);
    assert_eq!(
        millis,
        second
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
    );
    let before = sim.calls().get("b2_upload_file").copied();
    let result = sync(&client, &bucket, "", root.path(), SyncOptions::default())
        .await
        .unwrap();
    assert_eq!(result.skipped(), &["file"]);
    assert_eq!(sim.calls().get("b2_upload_file").copied(), before);
}

#[tokio::test]
async fn cooperative_cancellation_bounds_stalled_cleanup() {
    use b2_sdk::sync::SyncCancellation;
    let sim = Simulator::new();
    let bucket = sim.seed("sync-cleanup-timeout");
    let started = Arc::new(tokio::sync::Notify::new());
    let cleanup_started = Arc::new(tokio::sync::Notify::new());
    let transport = PauseCleanup {
        inner: PauseParts {
            sim: sim.clone(),
            started: started.clone(),
            release: Arc::new(tokio::sync::Semaphore::new(0)),
        },
        cleanup_started: cleanup_started.clone(),
        cleanup_release: Arc::new(tokio::sync::Semaphore::new(0)),
    };
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(transport))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("large"), vec![42; 5_000_001]).unwrap();
    let path = root.path().to_owned();
    let token = SyncCancellation::new();
    let options = SyncOptions::default().with_cancellation(token.clone());
    let job = tokio::spawn(async move { sync(&client, &bucket, "", &path, options).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), started.notified())
        .await
        .unwrap();
    token.cancel();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        cleanup_started.notified(),
    )
    .await
    .unwrap();
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(31)).await;
    let error = job.await.unwrap().unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Cancelled);
    assert!(error.to_string().contains("cleanup"));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[derive(Debug)]
struct InvalidLargeChecksumListing(Simulator);
impl b2_sdk::transport::HttpTransport for InvalidLargeChecksumListing {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        let listing = request.uri().path().ends_with("b2_list_file_names");
        Box::pin(async move {
            let mut response = b2_sdk::transport::HttpTransport::execute(&self.0, request).await?;
            if listing && response.status().is_success() {
                let mut page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
                for file in page["files"].as_array_mut().unwrap() {
                    if file["fileName"] == "prefix/a" {
                        file["contentSha1"] = serde_json::json!("none");
                        file["fileInfo"]["large_file_sha1"] = serde_json::json!("not-a-digest");
                    }
                }
                *response.body_mut() = bytes::Bytes::from(page.to_string());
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
async fn malformed_large_checksum_is_isolated_instead_of_overwriting() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-invalid-large-checksum");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(InvalidLargeChecksumListing(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let previous = client
        .files()
        .upload(
            &bucket,
            "prefix/a",
            bytes::Bytes::from_static(b"old"),
            b2_sdk::UploadOptions::default(),
        )
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), b"new").unwrap();
    std::fs::write(root.path().join("b"), b"ok").unwrap();
    let error = sync(
        &client,
        &bucket,
        "prefix",
        root.path(),
        SyncOptions::default().with_compare(b2_sdk::sync::Comparator::Sha1),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::PartialFailure);
    assert_eq!(error.result().failed().len(), 1);
    assert_eq!(error.result().failed()[0].path(), std::path::Path::new("a"));
    assert_eq!(error.result().uploaded(), &["b"]);
    let verifier = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    assert_eq!(
        verifier
            .files()
            .info_by_name(&bucket, "prefix/a")
            .await
            .unwrap()
            .version
            .file_id,
        previous.file_id
    );
}

#[tokio::test]
async fn multipart_upload_failure_reports_failed_cleanup_and_preserves_original_error() {
    use b2_sdk::transport::ScriptedFailure;
    let sim = Simulator::new().with_failures(vec![
        ScriptedFailure::new("b2_upload_part", 1, 400, "bad_request", "part refused"),
        ScriptedFailure::new(
            "b2_cancel_large_file",
            1,
            400,
            "bad_request",
            "cancel refused",
        ),
    ]);
    let bucket = sim.seed("sync-upload-and-cleanup-failure");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(PauseParts {
                sim: sim.clone(),
                started: Arc::new(tokio::sync::Notify::new()),
                release: Arc::new(tokio::sync::Semaphore::new(8)),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let previous = client
        .files()
        .upload(
            &bucket,
            "large",
            bytes::Bytes::from_static(b"old"),
            b2_sdk::UploadOptions::default(),
        )
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("large"), vec![42; 5_000_001]).unwrap();
    let error = sync(&client, &bucket, "", root.path(), SyncOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::PartialFailure);
    assert_eq!(error.result().failed().len(), 1);
    let failure = error.result().failed()[0].error();
    assert_eq!(failure.kind(), b2_sdk::ErrorKind::Api);
    assert_eq!(failure.status(), Some(400));
    assert!(
        failure.to_string().contains("cleanup"),
        "failed cleanup not reported: {failure}"
    );
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    assert_eq!(
        client
            .files()
            .info_by_name(&bucket, "large")
            .await
            .unwrap()
            .version
            .file_id,
        previous.file_id
    );
}

#[derive(Debug)]
struct HoldStartResponse {
    sim: Simulator,
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Semaphore>,
}
impl b2_sdk::transport::HttpTransport for HoldStartResponse {
    fn execute(
        &self,
        request: http::Request<bytes::Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
    > {
        let path = request.uri().path().to_owned();
        Box::pin(async move {
            let mut response =
                b2_sdk::transport::HttpTransport::execute(&self.sim, request).await?;
            if path.ends_with("b2_authorize_account") && response.status().is_success() {
                let mut value: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
                value["apiInfo"]["storageApi"]["recommendedPartSize"] =
                    serde_json::json!(5_000_000);
                *response.body_mut() = bytes::Bytes::from(value.to_string());
            }
            if path.ends_with("b2_start_large_file") && response.status().is_success() {
                self.started.notify_one();
                self.release.acquire().await.unwrap().forget();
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
        b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request)
    }
}

async fn cancel_during_multipart_start(
    sim: &Simulator,
    bucket: &b2_sdk::types::BucketId,
) -> b2_sdk::sync::SyncError {
    use b2_sdk::sync::SyncCancellation;
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(HoldStartResponse {
                sim: sim.clone(),
                started: started.clone(),
                release: release.clone(),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("large"), vec![42; 5_000_001]).unwrap();
    let path = root.path().to_owned();
    let token = SyncCancellation::new();
    let options = SyncOptions::default().with_cancellation(token.clone());
    let bucket = bucket.clone();
    let mut job = tokio::spawn(async move { sync(&client, &bucket, "", &path, options).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), started.notified())
        .await
        .unwrap();
    token.cancel();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut job)
            .await
            .is_err(),
        "sync returned before the started file ID was available"
    );
    release.add_permits(1);
    let error = tokio::time::timeout(std::time::Duration::from_secs(10), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Cancelled);
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_upload_part"), None);
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    error
}

#[tokio::test]
async fn cancellation_waits_for_started_file_id_then_cancels_it() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-cancel-inflight-start");
    let error = cancel_during_multipart_start(&sim, &bucket).await;
    assert!(error.result().failed().is_empty());
}

#[tokio::test]
async fn cancellation_preserves_unfinished_file_id_when_multipart_cleanup_fails() {
    use b2_sdk::transport::{HttpTransport, ScriptedFailure};

    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_cancel_large_file",
        1,
        400,
        "bad_request",
        "cancel refused",
    )]);
    let bucket = sim.seed("sync-cancel-inflight-start-cleanup-failure");
    let error = cancel_during_multipart_start(&sim, &bucket).await;
    assert!(
        error.to_string().contains(
            "sync cancelled; multipart cleanup failed or timed out; remote outcome may be unknown"
        ),
        "unexpected cancellation error: {error}"
    );

    let request = http::Request::post("/b2api/v4/b2_list_unfinished_large_files")
        .header("authorization", "simulator-token")
        .body(bytes::Bytes::from(
            serde_json::json!({"bucketId": bucket}).to_string(),
        ))
        .unwrap();
    let response = sim.execute(request).await.unwrap();
    assert!(response.status().is_success());
    let listing: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    let unfinished_id = listing["files"][0]["fileId"]
        .as_str()
        .expect("the rejected cancellation must leave an unfinished file");

    let [failure] = error.result().failed() else {
        panic!(
            "expected one failed sync path, got {:?}",
            error.result().failed()
        );
    };
    assert_eq!(failure.path(), std::path::Path::new("large"));
    assert_eq!(failure.error().kind(), b2_sdk::ErrorKind::Cancelled);
    assert_eq!(
        failure.error().orphaned_file_id().map(|id| id.as_str()),
        Some(unfinished_id)
    );
}

#[tokio::test]
async fn cancellation_reports_unknown_start_outcome_when_response_stalls() {
    use b2_sdk::sync::SyncCancellation;
    let sim = Simulator::new();
    let bucket = sim.seed("sync-cancel-start-timeout");
    let started = Arc::new(tokio::sync::Notify::new());
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(HoldStartResponse {
                sim: sim.clone(),
                started: started.clone(),
                release: Arc::new(tokio::sync::Semaphore::new(0)),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("large"), vec![42; 5_000_001]).unwrap();
    let path = root.path().to_owned();
    let token = SyncCancellation::new();
    let options = SyncOptions::default().with_cancellation(token.clone());
    let job = tokio::spawn(async move { sync(&client, &bucket, "", &path, options).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), started.notified())
        .await
        .unwrap();
    token.cancel();
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(31)).await;
    let error = job.await.unwrap().unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Cancelled);
    assert!(
        error.to_string().contains("cleanup"),
        "unknown start outcome must be visible: {error}"
    );
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[tokio::test]
async fn uncancelled_multipart_start_is_not_limited_by_cleanup_deadline() {
    let sim = Simulator::new();
    let bucket = sim.seed("sync-slow-start");
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(HoldStartResponse {
                sim: sim.clone(),
                started: started.clone(),
                release: release.clone(),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("large"), vec![42; 5_000_001]).unwrap();
    let path = root.path().to_owned();
    let job =
        tokio::spawn(
            async move { sync(&client, &bucket, "", &path, SyncOptions::default()).await },
        );
    tokio::time::timeout(std::time::Duration::from_secs(15), started.notified())
        .await
        .unwrap();
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(31)).await;
    tokio::task::yield_now().await;
    assert!(
        !job.is_finished(),
        "uncancelled sync timed out at the cleanup deadline"
    );
    release.add_permits(1);
    let result = job.await.unwrap().unwrap();
    assert_eq!(result.uploaded(), &["large"]);
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[derive(Debug)]
struct HoldUploadResponse {
    sim: Simulator,
    uploaded: Arc<tokio::sync::Notify>,
}
impl b2_sdk::transport::HttpTransport for HoldUploadResponse {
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
        Box::pin(async move {
            let response =
                b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request).await?;
            self.uploaded.notify_one();
            std::future::pending::<()>().await;
            Ok(response)
        })
    }
}

#[tokio::test]
async fn cancellation_reports_unknown_single_upload_outcome() {
    use b2_sdk::sync::SyncCancellation;
    let sim = Simulator::new();
    let bucket = sim.seed("sync-cancel-single-outcome");
    let uploaded = Arc::new(tokio::sync::Notify::new());
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(HoldUploadResponse {
                sim: sim.clone(),
                uploaded: uploaded.clone(),
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("one"), b"data").unwrap();
    let token = SyncCancellation::new();
    let options = SyncOptions::default().with_cancellation(token.clone());
    let path = root.path().to_owned();
    let task_client = client.clone();
    let task_bucket = bucket.clone();
    let job =
        tokio::spawn(async move { sync(&task_client, &task_bucket, "", &path, options).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), uploaded.notified())
        .await
        .unwrap();
    token.cancel();
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Cancelled);
    assert!(
        error.to_string().contains("unknown"),
        "remote outcome must be disclosed: {error}"
    );
    assert!(error.result().uploaded().is_empty());
    assert_eq!(
        client
            .files()
            .info_by_name(&bucket, "one")
            .await
            .unwrap()
            .version
            .content_length,
        4
    );
}

#[tokio::test]
async fn invalid_sync_sources_are_reported_without_uploads() {
    let simulator = Simulator::new();
    let bucket = simulator.seed("sync-invalid-sources");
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
    let root = tempfile::tempdir().unwrap();
    let error = sync(
        &client,
        &bucket,
        "prefix",
        &root.path().join("missing"),
        SyncOptions::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert_eq!(error.error().kind(), b2_sdk::ErrorKind::StreamIo);
    assert!(std::error::Error::source(&error).is_some());
    assert!(error.into_result().uploaded().is_empty());
    assert_eq!(simulator.calls().get("b2_list_file_names"), None);

    let file = root.path().join("pre-epoch");
    std::fs::File::create(&file)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH - std::time::Duration::from_secs(86_400))
        .unwrap();
    let long_prefix = "x".repeat(1_020);
    let invalid_name = sync(
        &client,
        &bucket,
        &long_prefix,
        root.path(),
        SyncOptions::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(invalid_name.kind(), b2_sdk::ErrorKind::PartialFailure);
    let invalid_name = invalid_name.into_result();
    assert_eq!(invalid_name.failed().len(), 1);
    assert_eq!(
        invalid_name.failed()[0].error().kind(),
        b2_sdk::ErrorKind::InvalidConfig
    );
    assert!(
        invalid_name.failed()[0]
            .error()
            .to_string()
            .contains("invalid remote sync name")
    );
    let invalid_time = sync(
        &client,
        &bucket,
        "prefix",
        root.path(),
        SyncOptions::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(invalid_time.kind(), b2_sdk::ErrorKind::PartialFailure);
    let invalid_time = invalid_time.into_result();
    assert_eq!(invalid_time.failed().len(), 1);
    assert_eq!(
        invalid_time.failed()[0].path(),
        std::path::Path::new("pre-epoch")
    );
    assert!(
        invalid_time.failed()[0]
            .error()
            .to_string()
            .contains("modification time")
    );
    assert_eq!(simulator.calls().get("b2_upload_file"), None);
}

#[tokio::test]
async fn pre_cancelled_sync_has_no_filesystem_or_service_side_effects() {
    let sim = Simulator::new();
    let bucket = sim.seed("cancelled-preflight");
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
    let cancellation = b2_sdk::sync::SyncCancellation::new();
    cancellation.cancel();
    let missing = tempfile::tempdir().unwrap().path().join("missing");
    let error = sync(
        &client,
        &bucket,
        "",
        &missing,
        SyncOptions::default().with_cancellation(cancellation),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Cancelled);
    assert!(error.result().failed().is_empty());
    assert!(error.result().uploaded().is_empty());
    assert_eq!(sim.calls().get("b2_list_file_names"), None);
    assert_eq!(sim.calls().get("b2_upload_file"), None);
}

#[tokio::test]
async fn sync_reports_panicking_upload_task_with_completed_results() {
    #[derive(Debug)]
    struct PanicUpload(Simulator);
    impl b2_sdk::transport::HttpTransport for PanicUpload {
        fn execute(
            &self,
            req: http::Request<bytes::Bytes>,
        ) -> b2_sdk::transport::BoxFuture<
            '_,
            Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
        > {
            self.0.execute(req)
        }

        fn execute_upload(
            &self,
            req: http::Request<b2_sdk::transport::RequestBody>,
        ) -> b2_sdk::transport::BoxFuture<
            '_,
            Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
        > {
            if req.headers()["x-bz-file-name"] == "prefix/b" {
                return Box::pin(async { panic!("synthetic upload task panic") });
            }
            self.0.execute_upload(req)
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("upload-task-failure");
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(Arc::new(PanicUpload(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), b"complete").unwrap();
    std::fs::write(root.path().join("b"), b"fails").unwrap();
    let error = sync(
        &client,
        &bucket,
        "prefix",
        root.path(),
        SyncOptions::default().with_concurrency(1),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert!(error.to_string().contains("sync upload task failed"));
    assert_eq!(error.result().uploaded(), &["a"]);
    assert_eq!(error.result().bytes_uploaded(), 8);
    assert_eq!(sim.calls().get("b2_upload_file"), Some(&1));
}

#[tokio::test]
async fn cancellation_during_destination_listing_returns_without_uploading() {
    #[derive(Debug)]
    struct PendingListing {
        sim: Simulator,
        entered: tokio::sync::Notify,
    }
    impl b2_sdk::transport::HttpTransport for PendingListing {
        fn execute(
            &self,
            request: http::Request<bytes::Bytes>,
        ) -> b2_sdk::transport::BoxFuture<
            '_,
            Result<http::Response<bytes::Bytes>, b2_sdk::transport::TransportError>,
        > {
            if request.uri().path().ends_with("b2_list_file_names") {
                return Box::pin(async {
                    self.entered.notify_one();
                    std::future::pending().await
                });
            }
            self.sim.execute(request)
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("sync-listing-cancel");
    let transport = Arc::new(PendingListing {
        sim: sim.clone(),
        entered: tokio::sync::Notify::new(),
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(transport.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("would-upload"), b"content").unwrap();
    let token = b2_sdk::sync::SyncCancellation::new();
    let options = SyncOptions::default().with_cancellation(token.clone());
    let result = sync(&client, &bucket, "", dir.path(), options);
    tokio::pin!(result);
    tokio::select! {
        early = &mut result => panic!("listing ended early: {early:?}"),
        signal = tokio::time::timeout(std::time::Duration::from_secs(5), transport.entered.notified()) => signal.unwrap(),
    }
    token.cancel();
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), result)
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Cancelled);
    assert!(error.result().uploaded().is_empty());
    assert_eq!(sim.calls().get("b2_upload_file"), None);
}
