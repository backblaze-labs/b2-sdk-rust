//! Live B2 re-key coverage and offline checks of the fixture lifecycle.
#![cfg(all(feature = "reqwest-backend", feature = "unstable-data-plane"))]

use b2_sdk::buckets::{Bucket, BucketCreate, BucketFilter};
use b2_sdk::encryption::SseCustomerKey;
use b2_sdk::files::copy::CopyOptions;
use b2_sdk::files::delete::DeleteVersionOptions;
use b2_sdk::files::download::{DownloadOptions, Verification};
use b2_sdk::files::{FileEntry, ListOptions};
use b2_sdk::types::BucketId;
use b2_sdk::{Client, ClientOptions, UploadOptions};
use bytes::Bytes;
use futures_util::{FutureExt, TryStreamExt, pin_mut};
use std::panic::AssertUnwindSafe;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::time::timeout;

type FixtureResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
const FIXTURE_TIMEOUT: Duration = Duration::from_secs(90);
// B2 reserves bucket names beginning with `b2-`. The SDK and simulator do not enforce it.
const FIXTURE_PREFIX: &str = "rust-sdk-ci-";
const FIXTURE_SUFFIX_LEN: usize = 16;
const PAYLOAD: &[u8] = b"B2 Rust SDK live re-key fixture";

#[tokio::test]
#[ignore = "requires a throwaway B2 account with bucket and file permissions"]
async fn live_sse_c_rekey_roundtrip() -> FixtureResult {
    let name = tempfile::Builder::new()
        .prefix(FIXTURE_PREFIX)
        .rand_bytes(FIXTURE_SUFFIX_LEN)
        .tempdir()?;
    let name = name.path().file_name().ok_or("missing fixture name")?;
    let name = &name.to_string_lossy().to_ascii_lowercase();
    println!("B2 fixture bucket: {name}");
    let client = live_client().await?;
    run_fixture(&client, name)
        .await
        .map_err(|error| live_diagnostic(&*error))?;
    println!("B2 verified SSE-C re-key and zero fixture buckets remaining");
    Ok(())
}

#[tokio::test]
#[ignore = "removes stale fixtures from the throwaway B2 account"]
async fn live_fixture_sweep() -> FixtureResult {
    let client = live_client().await?;
    timeout(FIXTURE_TIMEOUT, sweep_fixtures(&client))
        .await?
        .map_err(|error| live_diagnostic(&*error))?;
    println!("B2 live fixture sweep found zero remaining fixture buckets");
    Ok(())
}

async fn live_client() -> FixtureResult<Client> {
    let key_id = std::env::var("B2_APPLICATION_KEY_ID")?;
    let key = std::env::var("B2_APPLICATION_KEY")?;
    let client = timeout(
        FIXTURE_TIMEOUT,
        Client::new(key_id, key, ClientOptions::new()),
    )
    .await?
    .map_err(|error| live_diagnostic(&error))?;
    Ok(client)
}

async fn fixture_names(client: &Client) -> FixtureResult<Vec<String>> {
    let buckets = client.buckets().list(&BucketFilter::default()).await?;
    Ok(buckets
        .into_iter()
        .map(|bucket| bucket.bucket_name)
        .filter(|name| {
            name.strip_prefix(FIXTURE_PREFIX).is_some_and(|suffix| {
                suffix.len() == FIXTURE_SUFFIX_LEN
                    && suffix
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            })
        })
        .collect())
}

async fn sweep_fixtures(client: &Client) -> FixtureResult {
    let mut failures = Vec::new();
    for name in fixture_names(client).await? {
        if let Err(error) = clean_up(client, &name).await {
            failures.push(format!("{name}: {}", live_diagnostic(&*error)));
        }
    }
    let remaining = fixture_names(client).await?;
    if !remaining.is_empty() || !failures.is_empty() {
        return Err(format!(
            "fixture sweep failed, remaining buckets: {remaining:?}, errors: {failures:?}"
        )
        .into());
    }
    Ok(())
}

async fn find_bucket(client: &Client, name: &str) -> FixtureResult<Option<Bucket>> {
    let filter = BucketFilter {
        bucket_name: Some(name.to_owned()),
        ..Default::default()
    };
    let buckets = client.buckets().list(&filter).await?;
    Ok(buckets
        .into_iter()
        .find(|bucket| bucket.bucket_name == name))
}

async fn run_fixture(client: &Client, name: &str) -> FixtureResult {
    if timeout(FIXTURE_TIMEOUT, find_bucket(client, name))
        .await??
        .is_some()
    {
        return Err("fixture bucket already exists".into());
    }
    let created = timeout(
        FIXTURE_TIMEOUT,
        client.buckets().create(name, BucketCreate::default()),
    )
    .await;
    let test_result = match created {
        Ok(Ok(created)) if created.existed => return Err("fixture bucket already exists".into()),
        Ok(Ok(created)) if created.bucket.bucket_name == name => AssertUnwindSafe(async {
            timeout(
                FIXTURE_TIMEOUT,
                rekey_roundtrip(client, &created.bucket.bucket_id),
            )
            .await?
        })
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err("re-key test panicked".into())),
        Ok(Ok(_)) => Err("create returned a different bucket name".into()),
        Ok(Err(error)) if error.status() == Some(409) => return Err(error.into()),
        Ok(Err(error)) => Err(error.into()),
        Err(error) => Err(error.into()),
    };

    // Sweep after failure too. A create or upload response can get lost after B2 commits it.
    let cleanup: FixtureResult =
        async { timeout(FIXTURE_TIMEOUT, clean_up(client, name)).await? }.await;
    if let Err(error) = cleanup {
        if let Err(test_error) = test_result {
            eprintln!("Fixture test failed: {}", live_diagnostic(&*test_error));
        }
        return Err(format!("cleanup for {name} failed: {}", live_diagnostic(&*error)).into());
    }
    test_result
}

async fn rekey_roundtrip(client: &Client, bucket: &BucketId) -> FixtureResult {
    // These keys encrypt disposable test bytes. They are not account credentials.
    let source_key = SseCustomerKey::new([1; 32]);
    let destination_key = SseCustomerKey::new([2; 32]);
    let files = client.files();
    let source = files
        .upload(
            bucket,
            "rekey-source",
            Bytes::from_static(PAYLOAD),
            UploadOptions::default().with_customer_key(source_key.clone()),
        )
        .await?;
    let copied = files
        .copy(
            &source.file_id,
            bucket,
            "rekey-destination",
            CopyOptions::default()
                .with_source_sse(source_key, None)
                .with_destination_sse(destination_key.clone(), Some("sdk-live-test".into())),
        )
        .await?;
    let mut reader = files
        .download_by_id(
            &copied.file_id,
            DownloadOptions::default().with_sse_customer_key(destination_key),
        )
        .await?;
    let mut content = Vec::new();
    reader.read_to_end(&mut content).await?;
    if content != PAYLOAD || reader.verification() != Verification::Verified {
        return Err("copied content or checksum did not match".into());
    }
    Ok(())
}

async fn clean_up(client: &Client, name: &str) -> FixtureResult {
    let Some(bucket) = find_bucket(client, name).await? else {
        return Ok(());
    };
    let files = client.files();
    let versions = files.list_versions(
        &bucket.bucket_id,
        ListOptions::default().with_prefix("rekey-"),
    )?;
    pin_mut!(versions);
    let mut uploaded = Vec::new();
    while let Some(entry) = versions.try_next().await? {
        match entry {
            FileEntry::File(file) => uploaded.push((file.file_id, file.file_name)),
            _ => return Err("unexpected version in re-key fixture".into()),
        }
    }
    for (id, name) in uploaded {
        if let Err(error) = files
            .delete_version(&id, &name, DeleteVersionOptions::default())
            .await
            && !error.is_not_found()
        {
            return Err(error.into());
        }
    }
    client.buckets().delete(&bucket.bucket_id).await?;
    if find_bucket(client, name).await?.is_some() {
        return Err("fixture bucket still exists after deletion".into());
    }
    Ok(())
}

fn live_diagnostic(error: &(dyn std::error::Error + 'static)) -> String {
    if let Some(error) = error.downcast_ref::<b2_sdk::Error>() {
        format!("B2 error {:?}, HTTP {:?}", error.kind(), error.status())
    } else if error.is::<std::io::Error>() {
        "I/O failed during live fixture".into()
    } else {
        error.to_string()
    }
}

#[cfg(feature = "simulator")]
mod simulator_checks {
    use super::*;
    use b2_sdk::transport::{ScriptedFailure, Simulator};
    use std::sync::Arc;

    async fn simulate(simulator: &Simulator) -> Client {
        Client::new(
            "id",
            "simulator-key",
            ClientOptions::new()
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host()
                .with_transport(Arc::new(simulator.clone())),
        )
        .await
        .unwrap()
    }

    #[test]
    fn fixture_prefix_is_not_reserved() {
        assert!(!FIXTURE_PREFIX.starts_with("b2-"));
    }

    #[tokio::test]
    async fn fixture_cleans_up_after_rekey() {
        let simulator = Simulator::new();
        run_fixture(&simulate(&simulator).await, "rust-sdk-ci-success")
            .await
            .unwrap();
        let calls = simulator.calls();
        assert_eq!(calls.get("b2_copy_file"), Some(&1));
        assert_eq!(calls.get("b2_download_file_by_id"), Some(&1));
        assert_eq!(calls.get("b2_delete_file_version"), Some(&2));
        assert!(simulator.buckets().is_empty());
    }

    #[tokio::test]
    async fn fixture_cleans_up_after_copy_failure() {
        let simulator = Simulator::new().with_failures(vec![ScriptedFailure::new(
            "b2_copy_file",
            1,
            403,
            "access_denied",
            "simulated copy failure",
        )]);
        let error = run_fixture(&simulate(&simulator).await, "rust-sdk-ci-failure")
            .await
            .unwrap_err();
        let error = error.downcast::<b2_sdk::Error>().expect("copy API error");
        assert_eq!(error.kind(), b2_sdk::ErrorKind::Api);
        assert_eq!(error.status(), Some(403));
        assert_eq!(error.b2_code(), Some("access_denied"));
        let calls = simulator.calls();
        assert_eq!(calls.get("b2_copy_file"), Some(&1));
        assert_eq!(calls.get("b2_download_file_by_id"), None);
        assert_eq!(calls.get("b2_delete_file_version"), Some(&1));
        assert!(simulator.buckets().is_empty());
    }

    #[tokio::test]
    async fn preexisting_fixture_is_rejected_before_any_mutation() {
        let simulator = Simulator::new();
        let name = "rust-sdk-ci-abcdefgh12345678";
        let bucket = simulator.seed(name);
        let client = simulate(&simulator).await;

        let error = run_fixture(&client, name).await.unwrap_err();

        assert_eq!(error.to_string(), "fixture bucket already exists");
        let calls = simulator.calls();
        assert_eq!(calls.get("b2_list_buckets"), Some(&1));
        for name in [
            "b2_create_bucket",
            "b2_get_upload_url",
            "b2_copy_file",
            "b2_delete_file_version",
            "b2_delete_bucket",
        ] {
            assert!(!calls.contains_key(name), "unexpected {name}");
        }
        assert_eq!(simulator.buckets(), [name]);
        assert_eq!(
            find_bucket(&client, name).await.unwrap().unwrap().bucket_id,
            bucket
        );
    }

    #[tokio::test]
    async fn sweep_reports_failed_deletion_and_names_remaining_bucket() {
        let simulator = Simulator::new().with_failures(vec![ScriptedFailure::new(
            "b2_delete_bucket",
            1,
            403,
            "access_denied",
            "scripted delete failure",
        )]);
        let name = "rust-sdk-ci-abcdefghijklmnop";
        simulator.seed(name);
        let client = simulate(&simulator).await;

        let error = sweep_fixtures(&client)
            .await
            .expect_err("sweep must report a remaining fixture");
        let message = error.to_string();
        assert!(
            message.contains(&format!("remaining buckets: [\"{name}\"]")),
            "{message}"
        );
        assert!(
            message.contains(&format!(
                "errors: [\"{name}: B2 error Api, HTTP Some(403)\"]"
            )),
            "{message}"
        );
        assert_eq!(simulator.calls().get("b2_delete_bucket"), Some(&1));
        assert_eq!(simulator.buckets(), [name]);
    }

    #[derive(Debug)]
    struct RemovedAfterFailure(Simulator);

    impl b2_sdk::transport::HttpTransport for RemovedAfterFailure {
        fn execute(
            &self,
            req: http::Request<Bytes>,
        ) -> b2_sdk::transport::BoxFuture<
            '_,
            Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
        > {
            let final_list = req.uri().path().ends_with("/b2_list_buckets")
                && self.0.calls().get("b2_list_buckets") == Some(&2);
            Box::pin(async move {
                let response = self.0.execute(req).await?;
                if final_list {
                    Ok(http::Response::builder()
                        .status(200)
                        .body(Bytes::from_static(br#"{"buckets":[]}"#))
                        .unwrap())
                } else {
                    Ok(response)
                }
            })
        }
    }

    #[tokio::test]
    async fn sweep_reports_failure_even_if_bucket_disappears() {
        let simulator = Simulator::new().with_failures(vec![ScriptedFailure::new(
            "b2_delete_bucket",
            1,
            403,
            "access_denied",
            "scripted delete failure",
        )]);
        let name = "rust-sdk-ci-abcdefghijklmnop";
        simulator.seed(name);
        let client = Client::new(
            "id",
            "simulator-key",
            ClientOptions::new()
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host()
                .with_transport(Arc::new(RemovedAfterFailure(simulator))),
        )
        .await
        .unwrap();
        let message = sweep_fixtures(&client)
            .await
            .expect_err("failure must be reported")
            .to_string();
        assert!(message.contains("remaining buckets: []"), "{message}");
        assert!(
            message.contains(&format!(
                "errors: [\"{name}: B2 error Api, HTTP Some(403)\"]"
            )),
            "{message}"
        );
    }

    #[tokio::test]
    async fn sweep_removes_stale_fixtures_only() {
        let simulator = Simulator::new();
        let bucket = simulator.seed("rust-sdk-ci-abcdefghijklmnop");
        simulator.seed("rust-sdk-ci-abcdefgh12345678");
        let near_misses = [
            "test-sdk-ci-abcdefghijklmnop",
            "rust-sdk-ci-Abcdefghijklmnop",
            "rust-sdk-ci-abcdefghijklmno-",
            "rust-sdk-ci-abcdefghijklmnopq",
            "rust-sdk-ci-unrelated",
        ];
        for name in near_misses {
            simulator.seed(name);
        }
        let client = simulate(&simulator).await;
        rekey_roundtrip(&client, &bucket).await.unwrap();

        sweep_fixtures(&client).await.unwrap();

        assert_eq!(simulator.calls().get("b2_delete_file_version"), Some(&2));
        let mut expected = near_misses.to_vec();
        expected.sort_unstable();
        assert_eq!(simulator.buckets(), expected);
    }
}
