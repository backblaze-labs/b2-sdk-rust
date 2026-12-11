//! Live B2 re-key, multipart, key, retention and notification coverage, plus
//! offline fixture lifecycle checks.
#![cfg(all(feature = "reqwest-backend", feature = "unstable-data-plane"))]

use b2_sdk::buckets::notifications::{
    NotificationEvent, NotificationRule, NotificationTarget, WebhookTarget,
};
use b2_sdk::buckets::{Bucket, BucketCreate, BucketFilter};

use b2_sdk::encryption::SseCustomerKey;
use b2_sdk::files::compose::{ComposeOptions, ComposePart};
use b2_sdk::files::copy::{CopyOptions, CopyRange};
use b2_sdk::files::delete::{BypassGovernance, DeleteVersionOptions};
use b2_sdk::files::download::{DownloadOptions, Verification};
use b2_sdk::files::retention::{FileRetention, FileRetentionState, UpdateRetentionOptions};
use b2_sdk::files::upload::UploadVerification;
use b2_sdk::files::{FileEntry, ListOptions};
use b2_sdk::keys::CreateKeyOptions;
use b2_sdk::types::{BucketId, Capability, LegalHold, RetentionMode};
use b2_sdk::{Client, ClientOptions, UploadOptions};
use bytes::Bytes;
use futures_util::{FutureExt, TryStreamExt, pin_mut};
use std::panic::AssertUnwindSafe;
use std::time::{Duration, SystemTime};
use tokio::io::AsyncReadExt;
use tokio::time::timeout;

type FixtureResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
const FIXTURE_TIMEOUT: Duration = Duration::from_secs(90);
// B2 reserves bucket names beginning with `b2-`. The SDK and simulator do not enforce it.
const FIXTURE_PREFIX: &str = "rust-sdk-ci-";
const FIXTURE_SUFFIX_LEN: usize = 16;
const PAYLOAD: &[u8] = b"B2 Rust SDK live re-key fixture";
const LARGE_PART_BYTES: usize = 5_000_001;

#[tokio::test]
#[ignore = "requires a throwaway B2 account with bucket and file permissions"]
async fn live_sse_c_rekey_roundtrip() -> FixtureResult {
    let name = fixture_name()?;
    println!("B2 fixture bucket: {name}");
    let client = live_client().await?;
    run_fixture(&client, &name)
        .await
        .map_err(|error| live_diagnostic(&*error))?;
    println!("B2 verified SSE-C re-key and zero fixture buckets remaining");
    Ok(())
}

// Exercises two uploaded parts and b2_finish_large_file on B2; does not cover
// retries or resume. Expected two parts of 5,000,001 bytes and 10,000,002 output
// bytes follow https://www.backblaze.com/docs/cloud-storage-create-large-files-with-the-native-api
#[tokio::test]
#[ignore = "requires a throwaway B2 account with bucket and file permissions"]
async fn live_large_file_upload_finish() -> FixtureResult {
    let name = fixture_name()?;
    println!("B2 fixture bucket: {name}");
    let client = live_client().await?;
    run_fixture_case(&client, &name, FixtureCase::LargeUpload)
        .await
        .map_err(|error| live_diagnostic(&*error))?;
    println!("B2 verified multipart upload/finish and zero fixture buckets remaining");
    Ok(())
}

// Exercises b2_copy_part twice and b2_finish_large_file on B2; does not cover
// encrypted copies or retries. Expected two copied parts of 5,000,001 bytes
// follow https://www.backblaze.com/docs/cloud-storage-create-large-files-with-the-native-api
// The round trip has a 90-second timeout. Six fixtures run with three threads
// under the live job's shared 8-minute limit; authorization, setup and
// cleanup have separate 90-second caps per fixture.
#[tokio::test]
#[ignore = "requires a throwaway B2 account with bucket and file permissions"]
async fn live_large_file_copy_finish() -> FixtureResult {
    let name = fixture_name()?;
    println!("B2 fixture bucket: {name}");
    let client = live_client().await?;
    run_fixture_case(&client, &name, FixtureCase::LargeCopy)
        .await
        .map_err(|error| live_diagnostic(&*error))?;
    println!("B2 verified multipart copy/finish and zero fixture buckets remaining");
    Ok(())
}

// Exercises b2_create_key, b2_list_keys and b2_delete_key with a bucket-scoped,
// short-lived key. Does not test authorizing with that key or multi-bucket scope.
// The one-hour lifetime is below B2's <1000-day b2_create_key limit:
// https://www.backblaze.com/apidocs/b2-create-key
#[tokio::test]
#[ignore = "requires the live key's writeKeys, listKeys and deleteKeys capabilities"]
async fn live_bucket_scoped_key_lifecycle() -> FixtureResult {
    run_live_case(FixtureCase::Keys).await
}

// Exercises b2_update_file_retention and b2_update_file_legal_hold, then fixture
// cleanup with bypassGovernance. Does not test compliance retention or expiry.
// Two days is within B2's documented 1-3000-day Object Lock range:
// https://help.backblaze.com/hc/en-us/articles/1260804786409-Default-Bucket-Retention-Immutability
#[tokio::test]
#[ignore = "requires the live key's retention, legal-hold and bypassGovernance capabilities"]
async fn live_governance_retention_and_legal_hold() -> FixtureResult {
    run_live_case(FixtureCase::Retention).await
}

// Exercises b2_set_bucket_notification_rules and readback, then clears the rule.
// Does not test webhook delivery. The single rule, HTTPS non-Backblaze target and
// 32-character alphanumeric secret stay within B2's 25-rule limit and target constraints:
// https://www.backblaze.com/apidocs/b2-set-bucket-notification-rules
#[tokio::test]
#[ignore = "requires the live key's writeBucketNotifications and readBucketNotifications capabilities"]
async fn live_bucket_notification_rule() -> FixtureResult {
    run_live_case(FixtureCase::Notifications).await
}

async fn run_live_case(case: FixtureCase) -> FixtureResult {
    let name = fixture_name()?;
    println!("B2 fixture bucket: {name}");
    let client = live_client().await?;
    run_fixture_case(&client, &name, case)
        .await
        .map_err(|error| live_diagnostic(&*error).into())
}

fn fixture_name() -> FixtureResult<String> {
    let path = tempfile::Builder::new()
        .prefix(FIXTURE_PREFIX)
        .rand_bytes(FIXTURE_SUFFIX_LEN)
        .tempdir()?;
    let name = path.path().file_name().ok_or("missing fixture name")?;
    Ok(name.to_string_lossy().to_ascii_lowercase())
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

#[derive(Clone, Copy)]
enum FixtureCase {
    Rekey,
    LargeUpload,
    LargeCopy,
    Keys,
    Retention,
    Notifications,
}

async fn run_fixture(client: &Client, name: &str) -> FixtureResult {
    run_fixture_case(client, name, FixtureCase::Rekey).await
}

async fn run_fixture_case(client: &Client, name: &str, case: FixtureCase) -> FixtureResult {
    if timeout(FIXTURE_TIMEOUT, find_bucket(client, name))
        .await??
        .is_some()
    {
        return Err("fixture bucket already exists".into());
    }
    let created = timeout(
        FIXTURE_TIMEOUT,
        client.buckets().create(
            name,
            BucketCreate {
                file_lock_enabled: matches!(case, FixtureCase::Retention).then_some(true),
                ..BucketCreate::default()
            },
        ),
    )
    .await;
    let test_result = match created {
        Ok(Ok(created)) if created.existed => return Err("fixture bucket already exists".into()),
        Ok(Ok(created)) if created.bucket.bucket_name == name => AssertUnwindSafe(async {
            timeout(FIXTURE_TIMEOUT, async {
                match case {
                    FixtureCase::Rekey => rekey_roundtrip(client, &created.bucket.bucket_id).await,
                    FixtureCase::LargeUpload => {
                        large_upload_roundtrip(client, &created.bucket.bucket_id).await
                    }
                    FixtureCase::LargeCopy => {
                        large_copy_roundtrip(client, &created.bucket.bucket_id).await
                    }
                    FixtureCase::Keys => {
                        key_roundtrip(client, &created.bucket.bucket_id, name).await
                    }
                    FixtureCase::Retention => {
                        retention_roundtrip(client, &created.bucket.bucket_id).await
                    }
                    FixtureCase::Notifications => {
                        notification_roundtrip(client, &created.bucket.bucket_id).await
                    }
                }
            })
            .await?
        })
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err("live fixture panicked".into())),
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

async fn large_upload_roundtrip(client: &Client, bucket: &BucketId) -> FixtureResult {
    let body = Bytes::from(vec![0x5a; LARGE_PART_BYTES * 2]);
    let files = client.files();
    let result = files
        .upload(
            bucket,
            "large-upload",
            body.clone(),
            UploadOptions::default().with_part_size(LARGE_PART_BYTES as u64),
        )
        .await?;
    if result.version().content_length != body.len() as u64
        || result.whole_file_verification() != UploadVerification::Verified
    {
        return Err("multipart upload size or verification did not match".into());
    }
    let mut reader = files
        .download_by_id(&result.version().file_id, DownloadOptions::default())
        .await?;
    let mut content = Vec::new();
    reader.read_to_end(&mut content).await?;
    if content.as_slice() != body.as_ref() || reader.verification() != Verification::Verified {
        return Err("multipart upload download or checksum did not match".into());
    }
    Ok(())
}

async fn large_copy_roundtrip(client: &Client, bucket: &BucketId) -> FixtureResult {
    let body = Bytes::from(vec![0x43; LARGE_PART_BYTES]);
    let files = client.files();
    let source = files
        .upload(bucket, "copy-source", body, UploadOptions::default())
        .await?;
    let range = CopyRange::new(0, LARGE_PART_BYTES as u64 - 1)?;
    let copied = files
        .compose(
            bucket,
            "large-copy",
            vec![
                ComposePart::copy(source.version().file_id.clone(), Some(range)),
                ComposePart::copy(source.version().file_id.clone(), None),
            ],
            ComposeOptions::default(),
        )
        .await?;
    if copied.content_length != (LARGE_PART_BYTES * 2) as u64 {
        return Err("multipart copy size did not match".into());
    }
    let mut reader = files
        .download_by_id(&copied.file_id, DownloadOptions::default())
        .await?;
    let mut content = Vec::new();
    reader.read_to_end(&mut content).await?;
    if content != vec![0x43; LARGE_PART_BYTES * 2] {
        return Err("multipart copied content did not match".into());
    }
    Ok(())
}

async fn key_roundtrip(client: &Client, bucket: &BucketId, name: &str) -> FixtureResult {
    client
        .files()
        .upload(
            bucket,
            "key-fixture",
            Bytes::from_static(PAYLOAD),
            UploadOptions::default(),
        )
        .await?;
    let keys = client.keys();
    let options = CreateKeyOptions::builder(vec![Capability::ReadFiles])
        .with_bucket_id(bucket.clone())
        .with_lifetime(Duration::from_secs(3600))
        .build()?;
    let created = keys.create(name, options).await?;
    let id = created.key.application_key_id.clone();
    let check: FixtureResult = async {
        if created.key.bucket_id.as_ref() != Some(bucket)
            || created.key.capabilities != [Capability::ReadFiles]
        {
            return Err("created key was not bucket scoped".into());
        }
        let listed = keys.list(Some(100))?;
        pin_mut!(listed);
        let mut found = false;
        while let Some(key) = listed.try_next().await? {
            if key.application_key_id == id {
                found = key.key_name == name
                    && key.bucket_id.as_ref() == Some(bucket)
                    && key.capabilities == [Capability::ReadFiles];
                break;
            }
        }
        if !found {
            return Err("created key was absent from scoped key listing".into());
        }
        Ok(())
    }
    .await;
    let deleted = keys.delete(&id).await?;
    if deleted.application_key_id != id {
        return Err("deleted key identity mismatch".into());
    }
    check
}

async fn retention_roundtrip(client: &Client, bucket: &BucketId) -> FixtureResult {
    let files = client.files();
    let name = "retention-fixture";
    let uploaded = files
        .upload(
            bucket,
            name,
            Bytes::from_static(PAYLOAD),
            UploadOptions::default(),
        )
        .await?;
    let before = SystemTime::now();
    let until = before + Duration::from_secs(2 * 86_400);
    let updated = files
        .update_retention(
            &uploaded.file_id,
            name,
            Some(FileRetention::new(RetentionMode::Governance, until)),
            UpdateRetentionOptions::default(),
        )
        .await?;
    if !matches!(updated.retention, FileRetentionState::Set(ref setting)
        if setting.mode == RetentionMode::Governance
            && setting.retain_until >= before + Duration::from_secs(86_400)
            && setting.retain_until <= before + Duration::from_secs(3 * 86_400))
    {
        return Err("governance retention was not reported".into());
    }
    let held = files
        .update_legal_hold(&uploaded.file_id, name, LegalHold::On)
        .await?;
    if held.legal_hold != LegalHold::On {
        return Err("legal hold was not enabled".into());
    }
    let released = files
        .update_legal_hold(&uploaded.file_id, name, LegalHold::Off)
        .await?;
    if released.legal_hold != LegalHold::Off {
        return Err("legal hold was not released".into());
    }
    // run_fixture_case calls clean_up, which must delete this retained version.
    Ok(())
}

async fn notification_roundtrip(client: &Client, bucket: &BucketId) -> FixtureResult {
    client
        .files()
        .upload(
            bucket,
            "notification-fixture",
            Bytes::from_static(PAYLOAD),
            UploadOptions::default(),
        )
        .await?;
    let buckets = client.buckets();
    let mut rule = NotificationRule::new(
        "sdk-live-notification",
        vec![NotificationEvent::ObjectCreatedUpload],
        NotificationTarget::Webhook(
            WebhookTarget::new("https://example.com/b2-rust-ci")
                .with_signing_secret("0123456789abcdef0123456789abcdef"),
        ),
    );
    rule.object_name_prefix = "notification-only/".into();
    let set = buckets.set_notification_rules(bucket, vec![rule]).await?;
    let read = buckets.notification_rules(bucket).await?;
    let check = if set.len() == 1
        && read.len() == 1
        && read[0].name == "sdk-live-notification"
        && read[0].event_types == [NotificationEvent::ObjectCreatedUpload]
        && read[0].object_name_prefix == "notification-only/"
        && matches!(&read[0].target_configuration, NotificationTarget::Webhook(target) if target.url() == "https://example.com/b2-rust-ci")
    {
        Ok(())
    } else {
        Err("notification rule was not returned".into())
    };
    buckets.set_notification_rules(bucket, vec![]).await?;
    check
}

async fn clean_up(client: &Client, name: &str) -> FixtureResult {
    let Some(bucket) = find_bucket(client, name).await? else {
        return Ok(());
    };
    let files = client.files();
    let versions = files.list_versions(&bucket.bucket_id, ListOptions::default())?;
    pin_mut!(versions);
    let mut uploaded = Vec::new();
    let mut started = Vec::new();
    while let Some(entry) = versions.try_next().await? {
        match entry {
            FileEntry::File(file) => uploaded.push((file.file_id, file.file_name)),
            FileEntry::HideMarker(marker) => uploaded.push((marker.file_id, marker.file_name)),
            FileEntry::Started(marker) => started.push(marker.file_id),
            _ => return Err("unexpected version in live fixture".into()),
        }
    }
    // A marker uploaded before creating a key lets a later sweep find a key whose
    // creation response was lost. Other fixtures need no key-management calls.
    if uploaded
        .iter()
        .any(|(_, file_name)| file_name == "key-fixture")
    {
        let fixture_keys: Result<_, b2_sdk::Error> = async {
            let keys = client.keys().list(Some(100))?;
            pin_mut!(keys);
            let mut fixture_keys = Vec::new();
            while let Some(key) = keys.try_next().await? {
                if key.key_name == name && key.bucket_id.as_ref() == Some(&bucket.bucket_id) {
                    fixture_keys.push(key.application_key_id);
                }
            }
            Ok(fixture_keys)
        }
        .await;
        match fixture_keys {
            Ok(ids) => {
                for id in ids {
                    client.keys().delete(&id).await?;
                }
            }
            Err(error) => eprintln!(
                "Could not list fixture keys for {name}: {}",
                live_diagnostic(&error)
            ),
        }
    }
    if uploaded
        .iter()
        .any(|(_, file_name)| file_name == "notification-fixture")
    {
        match client.buckets().notification_rules(&bucket.bucket_id).await {
            Ok(rules) if !rules.is_empty() => {
                client
                    .buckets()
                    .set_notification_rules(&bucket.bucket_id, vec![])
                    .await?;
            }
            Err(error) => eprintln!(
                "Could not read fixture notification rules for {name}: {}",
                live_diagnostic(&error)
            ),
            _ => {}
        }
    }
    // The simulator stores starts separately; B2 may also report them in version listings.
    let unfinished = files.list_unfinished_large_files(&bucket.bucket_id, None)?;
    pin_mut!(unfinished);
    while let Some(marker) = unfinished.try_next().await? {
        if !started.contains(&marker.file_id) {
            started.push(marker.file_id);
        }
    }
    for id in started {
        if let Err(error) = files.cancel_large_file(&id).await
            && !error.is_not_found()
        {
            return Err(error.into());
        }
    }
    for (id, name) in uploaded {
        if name == "retention-fixture" {
            files.update_legal_hold(&id, &name, LegalHold::Off).await?;
        }
        let options = if name == "retention-fixture" {
            DeleteVersionOptions::default().with_bypass_governance(BypassGovernance)
        } else {
            DeleteVersionOptions::default()
        };
        if let Err(error) = files.delete_version(&id, &name, options).await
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
    use b2_sdk::transport::{HttpTransport, RequestBody, ResponseBody, ScriptedFailure, Simulator};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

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

    #[derive(Debug)]
    struct RestrictedCleanup(Simulator);

    impl HttpTransport for RestrictedCleanup {
        fn execute_upload(
            &self,
            req: http::Request<RequestBody>,
        ) -> b2_sdk::transport::BoxFuture<
            '_,
            Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
        > {
            self.0.execute_upload(req)
        }

        fn execute_stream(
            &self,
            req: http::Request<Bytes>,
        ) -> b2_sdk::transport::BoxFuture<
            '_,
            Result<http::Response<ResponseBody>, b2_sdk::transport::TransportError>,
        > {
            self.0.execute_stream(req)
        }

        fn execute(
            &self,
            req: http::Request<Bytes>,
        ) -> b2_sdk::transport::BoxFuture<
            '_,
            Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
        > {
            let path = req.uri().path();
            let needs_extra_capability = path.ends_with("/b2_list_keys")
                || path.ends_with("/b2_get_bucket_notification_rules")
                || (path.ends_with("/b2_delete_file_version")
                    && serde_json::from_slice::<serde_json::Value>(req.body())
                        .ok()
                        .and_then(|body| body.get("bypassGovernance").and_then(|v| v.as_bool()))
                        == Some(true));
            Box::pin(async move {
                if needs_extra_capability {
                    return Ok(http::Response::builder()
                        .status(403)
                        .body(Bytes::from_static(
                            br#"{"status":403,"code":"access_denied","message":"capability unavailable"}"#,
                        ))
                        .unwrap());
                }
                self.0.execute(req).await
            })
        }
    }

    #[tokio::test]
    async fn ordinary_fixture_cleanup_needs_no_key_notification_or_bypass_capabilities() {
        let simulator = Simulator::new();
        let client = Client::new(
            "id",
            "simulator-key",
            ClientOptions::new()
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host()
                .with_transport(Arc::new(RestrictedCleanup(simulator.clone()))),
        )
        .await
        .unwrap();

        run_fixture(&client, "rust-sdk-ci-restricted")
            .await
            .unwrap();

        assert_eq!(simulator.calls().get("b2_delete_file_version"), Some(&2));
        assert!(simulator.buckets().is_empty());
    }

    #[tokio::test]
    async fn fixture_uploads_and_finishes_two_large_parts() {
        let simulator = Simulator::new();
        run_fixture_case(
            &simulate(&simulator).await,
            "rust-sdk-ci-large-upload",
            FixtureCase::LargeUpload,
        )
        .await
        .unwrap();
        let calls = simulator.calls();
        assert_eq!(calls.get("b2_upload_part"), Some(&2));
        assert_eq!(calls.get("b2_finish_large_file"), Some(&1));
        assert_eq!(calls.get("b2_delete_file_version"), Some(&1));
        assert!(simulator.buckets().is_empty());
    }

    #[tokio::test]
    async fn fixture_uploads_and_copies_parts_before_finishing() {
        let simulator = Simulator::new();
        run_fixture_case(
            &simulate(&simulator).await,
            "rust-sdk-ci-large-copy",
            FixtureCase::LargeCopy,
        )
        .await
        .unwrap();
        let calls = simulator.calls();
        assert_eq!(calls.get("b2_upload_part"), Some(&2));
        assert_eq!(calls.get("b2_copy_part"), Some(&1));
        assert_eq!(calls.get("b2_finish_large_file"), Some(&1));
        assert_eq!(calls.get("b2_delete_file_version"), Some(&2));
        assert!(simulator.buckets().is_empty());
    }

    #[tokio::test]
    async fn fixture_creates_lists_and_deletes_scoped_key() {
        let simulator = Simulator::new();
        run_fixture_case(
            &simulate(&simulator).await,
            "rust-sdk-ci-keytest12345678",
            FixtureCase::Keys,
        )
        .await
        .unwrap();
        let calls = simulator.calls();
        assert_eq!(calls.get("b2_create_key"), Some(&1));
        assert!(calls.get("b2_list_keys").copied().unwrap_or(0) >= 1);
        assert_eq!(calls.get("b2_delete_key"), Some(&1));
        assert_eq!(calls.get("b2_delete_file_version"), Some(&1));
        assert!(simulator.buckets().is_empty());
    }

    #[tokio::test]
    async fn fixture_releases_hold_and_bypasses_governance_cleanup() {
        let simulator = Simulator::new();
        run_fixture_case(
            &simulate(&simulator).await,
            "rust-sdk-ci-locktest1234567",
            FixtureCase::Retention,
        )
        .await
        .unwrap();
        let calls = simulator.calls();
        assert_eq!(calls.get("b2_update_file_retention"), Some(&1));
        assert!(calls.get("b2_update_file_legal_hold").copied().unwrap_or(0) >= 2);
        assert_eq!(calls.get("b2_delete_file_version"), Some(&1));
        assert!(simulator.buckets().is_empty());
    }

    #[tokio::test]
    async fn fixture_sets_reads_and_clears_notification_rule() {
        let simulator = Simulator::new();
        run_fixture_case(
            &simulate(&simulator).await,
            "rust-sdk-ci-notifytest123456",
            FixtureCase::Notifications,
        )
        .await
        .unwrap();
        let calls = simulator.calls();
        assert_eq!(calls.get("b2_set_bucket_notification_rules"), Some(&2));
        assert_eq!(calls.get("b2_delete_file_version"), Some(&1));
        assert!(
            calls
                .get("b2_get_bucket_notification_rules")
                .copied()
                .unwrap_or(0)
                >= 1
        );
        assert!(simulator.buckets().is_empty());
    }

    async fn seed_stale_file(client: &Client, bucket: &BucketId, name: &str) {
        client
            .files()
            .upload(
                bucket,
                name,
                Bytes::from_static(PAYLOAD),
                UploadOptions::default(),
            )
            .await
            .unwrap();
    }

    async fn seed_stale_notification(client: &Client, bucket: &BucketId) {
        seed_stale_file(client, bucket, "notification-fixture").await;
        let rule = NotificationRule::new(
            "sdk-live-notification",
            vec![NotificationEvent::ObjectCreatedUpload],
            NotificationTarget::Webhook(WebhookTarget::new("https://example.com/b2-rust-ci")),
        );
        client
            .buckets()
            .set_notification_rules(bucket, vec![rule])
            .await
            .unwrap();
    }

    #[derive(Debug)]
    struct TrackRuleClear(Simulator, Arc<AtomicBool>);

    impl HttpTransport for TrackRuleClear {
        fn execute_upload(
            &self,
            req: http::Request<RequestBody>,
        ) -> b2_sdk::transport::BoxFuture<
            '_,
            Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
        > {
            self.0.execute_upload(req)
        }

        fn execute(
            &self,
            req: http::Request<Bytes>,
        ) -> b2_sdk::transport::BoxFuture<
            '_,
            Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
        > {
            if req
                .uri()
                .path()
                .ends_with("/b2_set_bucket_notification_rules")
            {
                let body: serde_json::Value = serde_json::from_slice(req.body()).unwrap();
                if body["eventNotificationRules"] == serde_json::json!([]) {
                    self.1.store(true, Ordering::SeqCst);
                }
            }
            self.0.execute(req)
        }
    }

    #[tokio::test]
    async fn cleanup_reaps_stale_key_and_notification_fixtures() {
        let simulator = Simulator::new();
        let name = "rust-sdk-ci-stalefixture1234";
        let bucket = simulator.seed(name);
        let unrelated_bucket = simulator.seed("unrelated-bucket");
        let setup = simulate(&simulator).await;
        seed_stale_file(&setup, &bucket, "key-fixture").await;
        seed_stale_notification(&setup, &bucket).await;
        let options = CreateKeyOptions::builder(vec![Capability::ReadFiles])
            .with_bucket_id(bucket.clone())
            .build()
            .unwrap();
        let created = setup.keys().create(name, options).await.unwrap();
        let key_id = created.key.application_key_id;
        let other_name = setup
            .keys()
            .create(
                "unrelated-key",
                CreateKeyOptions::builder(vec![Capability::ReadFiles])
                    .with_bucket_id(bucket)
                    .build()
                    .unwrap(),
            )
            .await
            .unwrap()
            .key
            .application_key_id;
        let other_bucket = setup
            .keys()
            .create(
                name,
                CreateKeyOptions::builder(vec![Capability::ReadFiles])
                    .with_bucket_id(unrelated_bucket)
                    .build()
                    .unwrap(),
            )
            .await
            .unwrap()
            .key
            .application_key_id;
        let rule_cleared = Arc::new(AtomicBool::new(false));
        let cleanup = Client::new(
            "id",
            "simulator-key",
            ClientOptions::new()
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host()
                .with_transport(Arc::new(TrackRuleClear(
                    simulator.clone(),
                    rule_cleared.clone(),
                ))),
        )
        .await
        .unwrap();

        clean_up(&cleanup, name).await.unwrap();

        let keys = setup.keys().list(Some(100)).unwrap();
        pin_mut!(keys);
        let mut remaining = Vec::new();
        while let Some(key) = keys.try_next().await.unwrap() {
            remaining.push(key.application_key_id);
        }
        assert!(!remaining.contains(&key_id));
        assert!(remaining.contains(&other_name));
        assert!(remaining.contains(&other_bucket));
        assert!(rule_cleared.load(Ordering::SeqCst));
        assert_eq!(simulator.calls().get("b2_delete_key"), Some(&1));
        assert_eq!(simulator.buckets(), ["unrelated-bucket"]);
    }

    #[tokio::test]
    async fn cleanup_continues_when_key_listing_is_denied() {
        let simulator = Simulator::new().with_failures(vec![ScriptedFailure::new(
            "b2_list_keys",
            1,
            403,
            "access_denied",
            "listKeys unavailable",
        )]);
        let name = "rust-sdk-ci-keydenied1234567";
        let bucket = simulator.seed(name);
        let client = simulate(&simulator).await;
        seed_stale_file(&client, &bucket, "key-fixture").await;

        clean_up(&client, name).await.unwrap();

        assert_eq!(simulator.calls().get("b2_list_keys"), Some(&1));
        assert_eq!(simulator.calls().get("b2_delete_file_version"), Some(&1));
        assert!(simulator.buckets().is_empty());
    }

    #[tokio::test]
    async fn cleanup_continues_when_notification_read_is_denied() {
        let simulator = Simulator::new().with_failures(vec![ScriptedFailure::new(
            "b2_get_bucket_notification_rules",
            1,
            403,
            "access_denied",
            "readBucketNotifications unavailable",
        )]);
        let name = "rust-sdk-ci-notifydenied1234";
        let bucket = simulator.seed(name);
        let client = simulate(&simulator).await;
        seed_stale_notification(&client, &bucket).await;

        clean_up(&client, name).await.unwrap();

        assert_eq!(
            simulator.calls().get("b2_get_bucket_notification_rules"),
            Some(&1)
        );
        assert_eq!(simulator.calls().get("b2_delete_file_version"), Some(&1));
        assert!(simulator.buckets().is_empty());
    }

    #[tokio::test]
    async fn failed_notification_roundtrip_clears_rule_during_cleanup() {
        let simulator = Simulator::new().with_failures(vec![ScriptedFailure::new(
            "b2_get_bucket_notification_rules",
            1,
            403,
            "access_denied",
            "simulated interrupted roundtrip",
        )]);
        let name = "rust-sdk-ci-notifyfailed1234";
        let rule_cleared = Arc::new(AtomicBool::new(false));
        let client = Client::new(
            "id",
            "simulator-key",
            ClientOptions::new()
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host()
                .with_transport(Arc::new(TrackRuleClear(
                    simulator.clone(),
                    rule_cleared.clone(),
                ))),
        )
        .await
        .unwrap();
        let error = run_fixture_case(&client, name, FixtureCase::Notifications)
            .await
            .unwrap_err();

        assert_eq!(
            error.downcast_ref::<b2_sdk::Error>().unwrap().status(),
            Some(403)
        );
        assert_eq!(
            simulator.calls().get("b2_set_bucket_notification_rules"),
            Some(&2)
        );
        assert!(rule_cleared.load(Ordering::SeqCst));
        assert!(simulator.buckets().is_empty());
    }

    #[tokio::test]
    async fn fixture_uploads_and_finishes_two_large_parts() {
        let simulator = Simulator::new();
        run_fixture_case(
            &simulate(&simulator).await,
            "rust-sdk-ci-large-upload",
            FixtureCase::LargeUpload,
        )
        .await
        .unwrap();
        let calls = simulator.calls();
        assert_eq!(calls.get("b2_upload_part"), Some(&2));
        assert_eq!(calls.get("b2_finish_large_file"), Some(&1));
        assert_eq!(calls.get("b2_delete_file_version"), Some(&1));
        assert!(simulator.buckets().is_empty());
    }

    #[tokio::test]
    async fn fixture_copies_and_finishes_two_large_parts() {
        let simulator = Simulator::new();
        run_fixture_case(
            &simulate(&simulator).await,
            "rust-sdk-ci-large-copy",
            FixtureCase::LargeCopy,
        )
        .await
        .unwrap();
        let calls = simulator.calls();
        assert_eq!(calls.get("b2_copy_part"), Some(&2));
        assert_eq!(calls.get("b2_finish_large_file"), Some(&1));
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

    #[tokio::test]
    async fn cleanup_cancels_started_upload_and_removes_unrelated_versions() {
        let simulator = Simulator::new();
        let name = "rust-sdk-ci-abcdefghijklmnop";
        let bucket = simulator.seed(name);
        let client = simulate(&simulator).await;
        client
            .files()
            .upload(
                &bucket,
                "other-fixture",
                Bytes::from_static(PAYLOAD),
                UploadOptions::default(),
            )
            .await
            .unwrap();
        client.files().hide(&bucket, "other-fixture").await.unwrap();
        let start = http::Request::post("/b2api/v4/b2_start_large_file")
            .header("authorization", "simulator-token")
            .body(Bytes::from(
                serde_json::json!({"bucketId": bucket, "fileName": "rekey-unfinished"}).to_string(),
            ))
            .unwrap();
        assert!(
            simulator
                .execute(start)
                .await
                .unwrap()
                .status()
                .is_success()
        );

        clean_up(&client, name).await.unwrap();

        let calls = simulator.calls();
        assert_eq!(calls.get("b2_cancel_large_file"), Some(&1));
        assert_eq!(calls.get("b2_delete_file_version"), Some(&2));
        assert!(simulator.buckets().is_empty());
    }

    #[derive(Debug)]
    struct StartedInVersionListing(Simulator, serde_json::Value);

    impl HttpTransport for StartedInVersionListing {
        fn execute(
            &self,
            req: http::Request<Bytes>,
        ) -> b2_sdk::transport::BoxFuture<
            '_,
            Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
        > {
            let versions = req.uri().path().ends_with("/b2_list_file_versions");
            Box::pin(async move {
                let response = self.0.execute(req).await?;
                if !versions || !response.status().is_success() {
                    return Ok(response);
                }
                let mut page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
                page["files"].as_array_mut().unwrap().push(self.1.clone());
                Ok(http::Response::builder()
                    .status(200)
                    .body(Bytes::from(page.to_string()))
                    .unwrap())
            })
        }
    }

    #[tokio::test]
    async fn cleanup_cancels_started_entry_from_version_listing_once() {
        let simulator = Simulator::new();
        let name = "rust-sdk-ci-abcdefghijklmnop";
        let bucket = simulator.seed(name);
        let start = http::Request::post("/b2api/v4/b2_start_large_file")
            .header("authorization", "simulator-token")
            .body(Bytes::from(
                serde_json::json!({"bucketId": bucket, "fileName": "rekey-unfinished"}).to_string(),
            ))
            .unwrap();
        let response = simulator.execute(start).await.unwrap();
        assert!(response.status().is_success());
        let marker = serde_json::from_slice(response.body()).unwrap();
        let client = Client::new(
            "id",
            "simulator-key",
            ClientOptions::new()
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host()
                .with_transport(Arc::new(StartedInVersionListing(simulator.clone(), marker))),
        )
        .await
        .unwrap();

        clean_up(&client, name).await.unwrap();

        assert_eq!(simulator.calls().get("b2_cancel_large_file"), Some(&1));
        assert!(simulator.buckets().is_empty());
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
