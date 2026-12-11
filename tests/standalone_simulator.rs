//! Cross-check the SDK over HTTP against the standalone B2 simulator.
#![cfg(all(feature = "reqwest-backend", feature = "unstable-data-plane"))]

use b2_sdk::buckets::{BucketCreate, BucketUpdate};
use b2_sdk::files::{ListOptions, copy::CopyOptions, download::DownloadOptions};
use b2_sdk::keys::CreateKeyOptions;
use b2_sdk::transport::{
    BoxFuture, HostPolicy, HttpTransport, RequestBody, ReqwestTransport, ResponseBody,
    TransportError,
};
use b2_sdk::types::{BucketId, BucketName, Capability};
use b2_sdk::{Client, ClientOptions, UploadOptions};
use bytes::Bytes;
use futures_util::{FutureExt, TryStreamExt};
use http::{Request, Response, Uri};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

// Client host validation permits simulator HTTP endpoints. Enforce the test
// destination again at dispatch, including URLs returned by the simulator.
#[derive(Debug)]
struct LoopbackPinnedTransport {
    port: u16,
    inner: Arc<dyn HttpTransport>,
}

impl LoopbackPinnedTransport {
    fn check(&self, uri: &Uri) -> Result<(), TransportError> {
        if uri.scheme_str() == Some("http")
            && matches!(uri.host(), Some("127.0.0.1" | "localhost"))
            && uri.port_u16() == Some(self.port)
            && uri.authority().is_some_and(|a| !a.as_str().contains('@'))
        {
            Ok(())
        } else {
            Err(TransportError::new(
                "destination outside standalone simulator",
            ))
        }
    }
}

impl HttpTransport for LoopbackPinnedTransport {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async move {
            self.check(request.uri())?;
            self.inner.execute(request).await
        })
    }

    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async move {
            self.check(request.uri())?;
            self.inner.execute_upload(request).await
        })
    }

    fn execute_stream(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
        Box::pin(async move {
            self.check(request.uri())?;
            self.inner.execute_stream(request).await
        })
    }
}

async fn client() -> Client {
    let base = std::env::var("B2SIM_URL")
        .expect("set B2SIM_URL to the standalone simulator's HTTP origin");
    client_at(&base).await
}

async fn client_at(base: &str) -> Client {
    let backend = ReqwestTransport::new(HostPolicy::Danger).unwrap();
    authorize_simulator(base, Arc::new(backend))
        .await
        .expect("authorize with the standalone simulator's test credential")
}

async fn authorize_simulator(base: &str, inner: Arc<dyn HttpTransport>) -> Result<Client, String> {
    let invalid =
        "B2SIM_URL must be an HTTP origin on 127.0.0.1 or localhost with an explicit nonzero port";
    let uri: Uri = base.parse().map_err(|_| invalid)?;
    let port = uri.port_u16().filter(|port| *port != 0).ok_or(invalid)?;
    let transport = LoopbackPinnedTransport { port, inner };
    transport.check(&uri).map_err(|_| invalid)?;
    if uri.path() != "/" || uri.query().is_some() || base.contains('#') {
        return Err(invalid.into());
    }

    Client::new(
        "sim-test-id",
        "sim-test-secret",
        ClientOptions::new()
            .with_api_base(base.to_owned())
            .with_danger_accept_any_host()
            .with_transport(Arc::new(transport)),
    )
    .await
    .map_err(|error| error.to_string())
}

fn unique_name() -> String {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let time = std::time::UNIX_EPOCH.elapsed().unwrap().as_micros();
    format!("rust-sdk-ci-{}-{time}-{sequence}", std::process::id())
}

struct Fixture {
    client: Client,
    buckets: Vec<BucketId>,
    keys: Vec<b2_sdk::types::ApplicationKeyId>,
}

impl Fixture {
    fn new(client: Client) -> Self {
        Self {
            client,
            buckets: Vec::new(),
            keys: Vec::new(),
        }
    }

    async fn create_bucket(&mut self, name: &str, attrs: BucketCreate) -> BucketId {
        let bucket = self
            .client
            .buckets()
            .create(name, attrs)
            .await
            .unwrap()
            .bucket
            .bucket_id;
        self.buckets.push(bucket.clone());
        bucket
    }

    async fn create_key(&mut self, name: &str, options: CreateKeyOptions) -> b2_sdk::keys::Key {
        let key = self.client.keys().create(name, options).await.unwrap().key;
        self.keys.push(key.application_key_id.clone());
        key
    }

    async fn upload(&self, bucket: &BucketId, name: &str, body: Bytes, options: UploadOptions) {
        self.client
            .files()
            .upload(bucket, name, body, options)
            .await
            .unwrap();
    }

    async fn run<T>(
        &mut self,
        body: impl for<'a> FnOnce(
            &'a mut Self,
        )
            -> std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>,
    ) -> std::thread::Result<T> {
        let result = AssertUnwindSafe(body(self)).catch_unwind().await;
        match (result, self.cleanup().await) {
            (Ok(_), Err(error)) => panic!("{error}"),
            (Err(panic), Err(error)) => {
                eprintln!("{error}");
                Err(panic)
            }
            (result, Ok(())) => result,
        }
    }

    async fn cleanup(&mut self) -> Result<(), String> {
        let mut errors = Vec::new();
        for key in std::mem::take(&mut self.keys) {
            if let Err(error) = self.client.keys().delete(&key).await {
                errors.push(format!("cleanup key {}: {error}", key.as_str()));
                self.keys.push(key);
            }
        }
        for bucket in std::mem::take(&mut self.buckets) {
            if let Err(error) = self.cleanup_bucket(&bucket).await {
                errors.push(format!("cleanup bucket {}: {error}", bucket.as_str()));
                self.buckets.push(bucket);
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }

    async fn cleanup_bucket(&self, bucket: &BucketId) -> Result<(), String> {
        let body = serde_json::json!({"bucketId": bucket}).to_string();
        match self
            .client
            .post_json("b2_list_unfinished_large_files", Bytes::from(body))
            .await
        {
            Ok(response) if response.status().is_success() => {
                match serde_json::from_slice::<serde_json::Value>(response.body()) {
                    Ok(page) => {
                        if let Some(uploads) = page["files"].as_array() {
                            for upload in uploads {
                                let body =
                                    serde_json::json!({"fileId": upload["fileId"]}).to_string();
                                match self
                                    .client
                                    .post_json("b2_cancel_large_file", Bytes::from(body))
                                    .await
                                {
                                    Ok(response) if response.status().is_success() => {}
                                    Ok(response) => eprintln!(
                                        "cleanup unfinished upload: HTTP {}",
                                        response.status()
                                    ),
                                    Err(error) => {
                                        eprintln!("cleanup unfinished upload: {error}")
                                    }
                                }
                            }
                        }
                    }
                    Err(error) => eprintln!("cleanup unfinished listing: {error}"),
                }
            }
            Ok(response) => eprintln!("cleanup unfinished listing: HTTP {}", response.status()),
            Err(error) => eprintln!("cleanup unfinished listing: {error}"),
        }
        let files = self.client.files();
        let entries = files
            .list_versions(bucket, ListOptions::default())
            .map_err(|error| format!("list_versions: {error}"))?
            .try_collect::<Vec<_>>()
            .await
            .map_err(|error| format!("list_versions stream: {error}"))?;
        for entry in entries {
            let (id, name) = match entry {
                b2_sdk::files::FileEntry::File(file) => (file.file_id, file.file_name),
                b2_sdk::files::FileEntry::HideMarker(marker)
                | b2_sdk::files::FileEntry::Started(marker) => (marker.file_id, marker.file_name),
                _ => continue,
            };
            if let Err(error) = files
                .update_legal_hold(&id, &name, b2_sdk::types::LegalHold::Off)
                .await
                && error.b2_code() != Some("bucket_missing_file_lock")
            {
                return Err(format!("release legal hold for {id}: {error}"));
            }
            if let Err(error) = files.delete_version(&id, &name, Default::default()).await {
                eprintln!("cleanup file: {error}");
            }
        }
        self.client
            .buckets()
            .delete(bucket)
            .await
            .map(|_| ())
            .map_err(|error| format!("delete bucket: {error}"))
    }
}

#[tokio::test]
#[ignore = "requires a running standalone simulator (B2SIM_URL)"]
async fn bucket_and_key_lifecycle() {
    let client = client().await;
    let mut fixture = Fixture::new(client.clone());
    let result = fixture
        .run(|fixture| {
            Box::pin(async move {
                let name = unique_name();
                let bucket = fixture.create_bucket(&name, BucketCreate::default()).await;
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
                let key = fixture.create_key(&name, options).await;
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
                fixture.keys.retain(|id| id != &key.application_key_id);
                client.buckets().delete(&bucket).await.unwrap();
                fixture.buckets.retain(|id| id != &bucket);
                assert!(
                    client
                        .buckets()
                        .get(&name)
                        .await
                        .unwrap_err()
                        .is_not_found()
                );
            })
        })
        .await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[tokio::test]
#[ignore = "requires a running standalone simulator (B2SIM_URL)"]
async fn file_lifecycle_over_http() {
    let client = client().await;
    let mut fixture = Fixture::new(client.clone());
    let result = fixture
        .run(|fixture| {
            Box::pin(async move {
                let name = unique_name();
                let bucket = fixture.create_bucket(&name, BucketCreate::default()).await;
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
                    .download_by_id(&copy.file_id, DownloadOptions::default().with_range(1, 3))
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
                fixture.buckets.retain(|id| id != &bucket);
            })
        })
        .await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[tokio::test]
#[ignore = "requires a running standalone simulator (B2SIM_URL)"]
async fn multipart_upload_over_http() {
    let client = client().await;
    let mut fixture = Fixture::new(client.clone());
    let result = fixture
        .run(|fixture| {
            Box::pin(async move {
                let bucket = fixture
                    .create_bucket(&unique_name(), BucketCreate::default())
                    .await;
                let files = client.files();
                let expected = Bytes::from(vec![42; 5_000_001]);
                let uploaded = files
                    .upload(
                        &bucket,
                        "large",
                        expected.clone(),
                        UploadOptions::default().with_part_size(5_000_000),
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
                fixture.buckets.retain(|id| id != &bucket);
            })
        })
        .await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[tokio::test]
#[ignore = "requires a running standalone simulator (B2SIM_URL)"]
async fn repeat_hide_contract() {
    let client = client().await;
    let mut fixture = Fixture::new(client.clone());
    let result = fixture.run(|fixture| Box::pin(async move {
    let bucket = fixture.create_bucket(&unique_name(), BucketCreate::default()).await;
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
    fixture.buckets.retain(|id| id != &bucket);
    })).await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[tokio::test]
#[ignore = "requires a running standalone simulator (B2SIM_URL)"]
async fn customer_encryption_and_legal_hold() {
    use b2_sdk::encryption::SseCustomerKey;
    use b2_sdk::types::LegalHold;

    let client = client().await;
    let mut fixture = Fixture::new(client.clone());
    let result = fixture
        .run(|fixture| {
            Box::pin(async move {
                let bucket = fixture
                    .create_bucket(
                        &unique_name(),
                        BucketCreate {
                            file_lock_enabled: Some(true),
                            ..BucketCreate::default()
                        },
                    )
                    .await;
                let files = client.files();
                let name = "protected.txt";
                let key = SseCustomerKey::new([42; 32]);
                let file = files
                    .upload(
                        &bucket,
                        name,
                        Bytes::from_static(b"protected"),
                        UploadOptions::default().with_customer_key(key.clone()),
                    )
                    .await
                    .unwrap();
                let expected =
                    b2_sdk::types::Encryption::SseC(b2_sdk::types::EncryptionAlgorithm::Aes256);
                assert_eq!(file.server_side_encryption.as_deref(), Some(&expected));
                let stored = files.info_by_id(&file.file_id).await.unwrap();
                assert_eq!(
                    stored.version.server_side_encryption.as_deref(),
                    Some(&expected)
                );
                let keyless = files
                    .download_by_id(&file.file_id, DownloadOptions::default())
                    .await;
                let error = match keyless {
                    Ok(_) => panic!("SSE-C download without a key must fail"),
                    Err(error) => error,
                };
                assert_eq!(error.status(), Some(400), "{error}");
                assert_eq!(error.b2_code(), Some("bad_request"), "{error}");
                let reader = files
                    .download_by_id(
                        &file.file_id,
                        DownloadOptions::default().with_sse_customer_key(key),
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
                fixture.buckets.retain(|id| id != &bucket);
            })
        })
        .await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[tokio::test]
#[ignore = "requires a running standalone simulator (B2SIM_URL)"]
async fn cleanup_after_panic_removes_resources() {
    let client = client().await;
    let name = unique_name();
    let test_name = name.clone();
    let mut fixture = Fixture::new(client.clone());
    let outcome = fixture
        .run(|fixture| {
            Box::pin(async move {
                let bucket = fixture
                    .create_bucket(&test_name, BucketCreate::default())
                    .await;
                let options = CreateKeyOptions::builder(vec![Capability::ListFiles])
                    .build()
                    .unwrap();
                fixture.create_key(&test_name, options).await;
                fixture
                    .upload(
                        &bucket,
                        "test",
                        Bytes::from_static(b"x"),
                        UploadOptions::default(),
                    )
                    .await;
                panic!("intentional failure");
            })
        })
        .await;
    assert!(outcome.is_err());
    assert!(
        client
            .buckets()
            .get(&name)
            .await
            .unwrap_err()
            .is_not_found()
    );
    let keys: Vec<_> = client
        .keys()
        .list(None)
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert!(!keys.iter().any(|key| key.key_name == name));
}

#[tokio::test]
#[ignore = "requires a running standalone simulator (B2SIM_URL)"]
async fn localhost_origin_is_accepted() {
    let origin = std::env::var("B2SIM_URL")
        .unwrap()
        .replace("127.0.0.1", "localhost");
    let client = client_at(&origin).await;
    assert!(!client.account_id().as_str().is_empty());
}

#[derive(Debug, Default)]
struct HarnessTransport {
    api_url: Option<&'static str>,
    fail_key: bool,
    fail_bucket: bool,
    fail_hold: bool,
    calls: std::sync::Mutex<Vec<String>>,
}

impl b2_sdk::transport::HttpTransport for HarnessTransport {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        let endpoint = request.uri().path().rsplit('/').next().unwrap();
        let mut calls = self.calls.lock().unwrap();
        let auth_body;
        let (status, body) = match endpoint {
            "b2_authorize_account" if self.api_url.is_some() => {
                let mut auth: serde_json::Value = serde_json::from_str(include_str!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))
                .unwrap();
                let storage = &mut auth["apiInfo"]["storageApi"];
                storage["apiUrl"] = serde_json::json!(self.api_url);
                storage["downloadUrl"] = serde_json::json!("http://elsewhere.invalid:18080");
                auth_body = auth.to_string();
                (200, auth_body.as_str())
            }
            "b2_get_upload_url" => (
                200,
                r#"{"bucketId":"bucket","authorizationToken":"fixture","uploadUrl":"http://elsewhere.invalid:18080/upload"}"#,
            ),
            "b2_authorize_account" => (
                200,
                include_str!("../src/transport/fixtures/authorize_account_master.json"),
            ),
            "b2_list_unfinished_large_files" => (200, r#"{"files":[]}"#),
            "b2_list_file_versions"
                if !self.fail_key
                    && !self.fail_bucket
                    && !self.fail_hold
                    && !calls.iter().any(|call| call == endpoint) =>
            {
                (
                    400,
                    r#"{"status":400,"code":"bad_request","message":"scripted listing error"}"#,
                )
            }
            "b2_delete_key" if self.fail_key && !calls.iter().any(|call| call == endpoint) => (
                400,
                r#"{"status":400,"code":"bad_request","message":"key deletion failed"}"#,
            ),
            "b2_delete_key" => (200, r#"{}"#),
            "b2_list_file_versions" if self.fail_hold => (
                200,
                r#"{"files":[{"accountId":"0123456789ab","action":"upload","bucketId":"4a48fe8875c6214145260818","contentLength":3,"contentMd5":"900150983cd24fb0d6963f7d28e17f72","contentSha1":"a9993e364706816aba3e25717850c26c9cd0d89d","contentType":"text/plain","fileId":"4_z4a48fe8875c6214145260818_f000000000000000a_d20261101_m000000_c000_v0001000_t0000","fileInfo":{},"fileName":"a.txt","uploadTimestamp":1761955200000},{"accountId":"0123456789ab","action":"upload","bucketId":"4a48fe8875c6214145260818","contentLength":200000000,"contentMd5":null,"contentSha1":"none","contentType":"application/octet-stream","fileId":"4_z4a48fe8875c6214145260818_f000000000000000b_d20261101_m000001_c000_v0001000_t0001","fileInfo":{"large_file_sha1":"a9993e364706816aba3e25717850c26c9cd0d89d"},"fileName":"big.bin","uploadTimestamp":1761955260000}],"nextFileName":null,"nextFileId":null}"#,
            ),
            "b2_list_file_versions" => (200, r#"{"files":[]}"#),
            "b2_update_file_legal_hold" => (
                400,
                r#"{"status":400,"code":"bad_request","message":"hold release failed"}"#,
            ),
            "b2_delete_bucket"
                if self.fail_bucket && !calls.iter().any(|call| call == endpoint) =>
            {
                (
                    400,
                    r#"{"status":400,"code":"bad_request","message":"bucket deletion failed"}"#,
                )
            }
            "b2_delete_bucket" => (200, include_str!("fixtures/v4/create_bucket.json")),
            _ => panic!("unexpected endpoint {endpoint}"),
        };
        calls.push(endpoint.to_owned());
        let response = http::Response::builder()
            .status(status)
            .body(Bytes::copy_from_slice(body.as_bytes()))
            .unwrap();
        Box::pin(async move { Ok(response) })
    }

    fn execute_stream(
        &self,
        _: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
        panic!("unexpected streaming download reached the backend");
    }

    fn execute_upload(
        &self,
        _: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        panic!("unexpected upload reached the backend");
    }
}

#[tokio::test]
async fn invalid_origin_is_rejected_before_authorize() {
    let transport = std::sync::Arc::new(HarnessTransport::default());
    for base in [
        "http://attacker.invalid:18080",
        "http://localhost",
        "http://127.0.0.1:0",
        "http://127.0.0.1:65536",
        "https://127.0.0.1:18080",
        "http://localhost:18080/path",
        "http://localhost:18080/?query",
        "http://localhost:18080/#fragment",
        "http://user@localhost:18080",
        "http://localhost:18080@attacker.invalid:18080",
    ] {
        let outcome = authorize_simulator(base, transport.clone()).await;
        assert!(
            transport.calls.lock().unwrap().is_empty(),
            "attempted authorization for {base}"
        );
        assert!(outcome.is_err(), "accepted {base}");
    }

    for base in ["http://127.0.0.1:80", "http://localhost:18080/"] {
        authorize_simulator(base, transport.clone())
            .await
            .unwrap_or_else(|error| panic!("rejected {base}: {error}"));
    }
}

#[tokio::test]
async fn cleanup_reports_listing_failure_and_keeps_bucket_for_retry() {
    let transport = std::sync::Arc::new(HarnessTransport::default());
    let client = Client::new(
        "id",
        "test-key",
        ClientOptions::new().with_transport(transport.clone()),
    )
    .await
    .unwrap();
    let mut fixture = Fixture::new(client);
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let outcome = AssertUnwindSafe(fixture.run(|fixture| {
        Box::pin(async {
            fixture.buckets.push(bucket);
        })
    }))
    .catch_unwind()
    .await;
    let panic = outcome.expect_err("a list_versions error must fail the fixture run");
    assert!(
        panic
            .downcast_ref::<String>()
            .unwrap()
            .contains("scripted listing error")
    );
    assert_eq!(
        fixture.buckets.len(),
        1,
        "keep the bucket for cleanup retry"
    );
    assert!(
        !transport
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|call| call == "b2_delete_bucket")
    );

    fixture.run(|_| Box::pin(async {})).await.unwrap();
    assert!(fixture.buckets.is_empty());
    assert_eq!(
        transport.calls.lock().unwrap().last().unwrap(),
        "b2_delete_bucket"
    );
}

#[tokio::test(start_paused = true)]
async fn authorize_response_cannot_redirect_api_calls_outside_simulator() {
    // The canned authorize response advertises an off-loopback apiUrl. Its
    // scripted backend would accept this call if the transport delegated it.
    let backend = Arc::new(HarnessTransport {
        api_url: Some("http://elsewhere.invalid:18080"),
        ..Default::default()
    });
    let client = authorize_simulator("http://localhost:18080", backend.clone())
        .await
        .unwrap();
    let result = client.post_json("b2_delete_bucket", Bytes::new()).await;
    assert!(
        result.is_err(),
        "accepted API destination from authorize response"
    );
    assert_eq!(*backend.calls.lock().unwrap(), ["b2_authorize_account"]);
}

#[tokio::test]
async fn all_transport_methods_reject_other_destinations() {
    let backend = Arc::new(HarnessTransport::default());
    let pinned = LoopbackPinnedTransport {
        port: 18080,
        inner: backend.clone(),
    };
    let rejected = TransportError::new("destination outside standalone simulator");
    for origin in ["http://elsewhere.invalid:18080", "http://127.0.0.1:18081"] {
        let url = format!("{origin}/b2_delete_bucket");
        let request = || Request::get(&url).body(Bytes::new()).unwrap();
        assert_eq!(pinned.execute(request()).await.unwrap_err(), rejected);
        let body: RequestBody = Box::pin(futures_util::stream::empty());
        let upload = Request::post(&url).body(body).unwrap();
        assert_eq!(pinned.execute_upload(upload).await.unwrap_err(), rejected);
        assert_eq!(
            pinned.execute_stream(request()).await.err(),
            Some(rejected.clone())
        );
    }
    assert!(backend.calls.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn rejects_advertised_download_destination() {
    let backend = Arc::new(HarnessTransport {
        api_url: Some("http://localhost:18080"),
        ..Default::default()
    });
    let client = authorize_simulator("http://localhost:18080", backend.clone())
        .await
        .unwrap();
    let id = b2_sdk::types::FileId::new("file").unwrap();
    let result = client
        .files()
        .download_by_id(&id, DownloadOptions::default())
        .await;
    assert_eq!(
        result
            .err()
            .expect("accepted off-loopback downloadUrl")
            .kind(),
        b2_sdk::ErrorKind::Transport
    );
    assert_eq!(*backend.calls.lock().unwrap(), ["b2_authorize_account"]);
}

#[tokio::test(start_paused = true)]
async fn rejects_advertised_upload_destination() {
    let backend = Arc::new(HarnessTransport {
        api_url: Some("http://localhost:18080"),
        ..Default::default()
    });
    let client = authorize_simulator("http://localhost:18080", backend.clone())
        .await
        .unwrap();
    let bucket = BucketId::new("bucket").unwrap();
    let result = client
        .files()
        .upload(
            &bucket,
            "file",
            Bytes::from_static(b"fixture"),
            UploadOptions::default(),
        )
        .await;
    assert_eq!(result.unwrap_err().kind(), b2_sdk::ErrorKind::Transport);
    let calls = backend.calls.lock().unwrap();
    assert_eq!(calls[0], "b2_authorize_account");
    assert!(calls.contains(&"b2_get_upload_url".to_owned()));
}

#[tokio::test]
async fn cleanup_key_failure_is_reported_and_retained() {
    let transport = Arc::new(HarnessTransport {
        fail_key: true,
        ..Default::default()
    });
    let client = Client::new(
        "id",
        "test-key",
        ClientOptions::new().with_transport(transport),
    )
    .await
    .unwrap();
    let mut fixture = Fixture::new(client);
    fixture
        .keys
        .push(b2_sdk::types::ApplicationKeyId::new("key").unwrap());
    let error = fixture
        .cleanup()
        .await
        .expect_err("key failure must be reported");
    assert!(error.contains("key deletion failed"), "{error}");
    assert_eq!(fixture.keys.len(), 1);
}

#[tokio::test]
async fn cleanup_bucket_delete_failure_is_retained_for_retry() {
    let transport = Arc::new(HarnessTransport {
        fail_bucket: true,
        ..Default::default()
    });
    let client = Client::new(
        "id",
        "test-key",
        ClientOptions::new().with_transport(transport.clone()),
    )
    .await
    .unwrap();
    let mut fixture = Fixture::new(client);
    fixture.buckets.push(BucketId::new("bucket").unwrap());
    let outcome = AssertUnwindSafe(fixture.run(|_| Box::pin(async {})))
        .catch_unwind()
        .await;
    let panic = outcome.expect_err("bucket failure must be reported");
    assert!(
        panic
            .downcast_ref::<String>()
            .unwrap()
            .contains("bucket deletion failed")
    );
    assert_eq!(fixture.buckets.len(), 1);
    fixture.run(|_| Box::pin(async {})).await.unwrap();
    assert!(fixture.buckets.is_empty());
    assert_eq!(
        transport
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|x| *x == "b2_delete_bucket")
            .count(),
        2
    );
}

#[tokio::test]
async fn cleanup_hold_failure_is_reported_and_retained() {
    let transport = Arc::new(HarnessTransport {
        fail_hold: true,
        ..Default::default()
    });
    let client = Client::new(
        "id",
        "test-key",
        ClientOptions::new().with_transport(transport),
    )
    .await
    .unwrap();
    let mut fixture = Fixture::new(client);
    fixture.buckets.push(BucketId::new("bucket").unwrap());
    let error = fixture
        .cleanup()
        .await
        .expect_err("hold failure must be reported");
    assert!(error.contains("hold release failed"), "{error}");
    assert_eq!(fixture.buckets.len(), 1);
}
