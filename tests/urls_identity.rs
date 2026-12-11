#![cfg(feature = "unstable-data-plane")]
//! Bucket identities for prefix-scoped authorized URLs.
use b2_sdk::buckets::{BucketCreate, BucketFilter, BucketUpdate};
use b2_sdk::transport::{BoxFuture, HttpTransport, TransportError};
use b2_sdk::types::{BucketId, bucket::Bucket};
use b2_sdk::{Client, ClientOptions};
use bytes::Bytes;
use http::{Request, Response};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug)]
struct IdentityMock {
    auth: serde_json::Value,
    calls: Mutex<Vec<(String, serde_json::Value)>>,
    empty_list: AtomicBool,
}
impl HttpTransport for IdentityMock {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let path = request.uri().path().to_owned();
        let body = if path.ends_with("b2_authorize_account") {
            self.auth.to_string()
        } else {
            let value = serde_json::from_slice(request.body()).unwrap();
            self.calls.lock().unwrap().push((path.clone(), value));
            if path.ends_with("b2_list_buckets") {
                if self.empty_list.load(Ordering::SeqCst) {
                    "{\"buckets\":[]}".to_owned()
                } else {
                    include_str!("fixtures/v4/list_buckets.json").to_owned()
                }
            } else if path.ends_with("b2_create_bucket")
                || path.ends_with("b2_update_bucket")
                || path.ends_with("b2_delete_bucket")
            {
                let fixture: serde_json::Value =
                    serde_json::from_str(include_str!("fixtures/v4/list_buckets.json")).unwrap();
                fixture["buckets"][0].to_string()
            } else if path.ends_with("b2_get_download_authorization") {
                serde_json::json!({"authorizationToken":"test-token"}).to_string()
            } else {
                panic!("unexpected endpoint {path}");
            }
        };
        Box::pin(async move { Ok(Response::new(Bytes::from(body))) })
    }
}
async fn client(fixture: &str) -> (Client, Arc<IdentityMock>) {
    let auth: serde_json::Value = serde_json::from_str(fixture).unwrap();
    let transport = Arc::new(IdentityMock {
        auth,
        calls: Mutex::new(Vec::new()),
        empty_list: AtomicBool::new(false),
    });
    let client = Client::new(
        "id",
        "key",
        ClientOptions::new().with_transport(transport.clone()),
    )
    .await
    .unwrap();
    (client, transport)
}

#[tokio::test]
async fn auth_url_uses_identity_captured_before_bucket_fields_change() {
    let (client, transport) = client(include_str!(
        "../src/transport/fixtures/authorize_account_master.json"
    ))
    .await;
    let mut bucket = client.buckets().get("example-bucket").await.unwrap();
    let round_trip: Bucket =
        serde_json::from_value(serde_json::to_value(&bucket).unwrap()).unwrap();
    assert_eq!(
        bucket, round_trip,
        "wire equality does not depend on the private binding"
    );
    assert!(round_trip.bucket_ref().is_none());
    bucket.bucket_id = BucketId::new("attacker-id").unwrap();
    bucket.bucket_name = "other-bucket".into();
    let identity = bucket
        .bucket_ref()
        .expect("service result has a captured identity");
    transport.calls.lock().unwrap().clear();
    let url = client
        .urls()
        .auth_url(&identity, "file.txt", Duration::from_secs(60), None)
        .await
        .unwrap();
    assert!(url.expose().contains("/file/example-bucket/file.txt?"));
    let calls = transport.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].0.ends_with("b2_get_download_authorization"));
    assert_eq!(calls[0].1["bucketId"], "4a48fe8875c6214145260818");
}

#[test]
fn deserialized_bucket_cannot_forge_bound_identity() {
    let raw: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/v4/list_buckets.json")).unwrap();
    let bucket: Bucket = serde_json::from_value(raw["buckets"][0].clone()).unwrap();
    assert!(bucket.bucket_ref().is_none());
}

#[tokio::test]
async fn named_allowed_bucket_does_not_require_list_permission() {
    let mut auth: serde_json::Value = serde_json::from_str(include_str!(
        "fixtures/v4/authorize_account_single_bucket.json"
    ))
    .unwrap();
    auth["apiInfo"]["storageApi"]["allowed"]["capabilities"] =
        serde_json::json!(["shareFiles", "readFiles"]);
    let (client, transport) = client(&auth.to_string()).await;
    let id = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let identity = client
        .allowed_bucket_ref(&id)
        .expect("named allowed bucket");
    assert!(
        client
            .allowed_bucket_ref(&BucketId::new("unknown").unwrap())
            .is_none()
    );
    let url = client
        .urls()
        .auth_url(&identity, "file", Duration::from_secs(60), None)
        .await
        .unwrap();
    assert!(url.expose().contains("/file/example-bucket/file?"));
    let calls = transport.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].0.ends_with("b2_get_download_authorization"));
}

#[tokio::test]
async fn unnamed_allowed_bucket_cannot_form_an_identity() {
    let (client, transport) = client(include_str!(
        "fixtures/v4/authorize_account_deleted_bucket.json"
    ))
    .await;
    let id = BucketId::new("6c6a00aa97e8436367482a3a").unwrap();
    assert!(client.allowed_bucket_ref(&id).is_none());
    assert!(transport.calls.lock().unwrap().is_empty());
}

// Expected values below are literal identities in fixtures/v4/list_buckets.json; the mock
// does not cover live service behavior.
fn assert_fixture_identity(bucket: &Bucket) {
    let identity = bucket.bucket_ref().expect("response must be bound");
    assert_eq!(identity.id().as_str(), "4a48fe8875c6214145260818");
    assert_eq!(identity.name().as_str(), "example-bucket");
}

#[tokio::test]
async fn unrestricted_list_and_get_capture_identity() {
    let (client, _) = client(include_str!(
        "../src/transport/fixtures/authorize_account_master.json"
    ))
    .await;
    assert!(
        client
            .allowed_bucket_ref(&BucketId::new("4a48fe8875c6214145260818").unwrap())
            .is_none()
    );
    let buckets = client
        .buckets()
        .list(&BucketFilter::default())
        .await
        .unwrap();
    assert_fixture_identity(&buckets[0]);
    let round_trip: Bucket =
        serde_json::from_value(serde_json::to_value(&buckets[0]).unwrap()).unwrap();
    assert_eq!(buckets[0], round_trip);
    assert_fixture_identity(&client.buckets().get("example-bucket").await.unwrap());
}

#[tokio::test]
async fn restricted_list_merge_captures_identity() {
    let (client, mock) = client(include_str!(
        "fixtures/v4/authorize_account_single_bucket.json"
    ))
    .await;
    let buckets = client
        .buckets()
        .list(&BucketFilter::default())
        .await
        .unwrap();
    assert_fixture_identity(&buckets[0]);
    assert_eq!(
        mock.calls.lock().unwrap()[0].1["bucketId"],
        "4a48fe8875c6214145260818"
    );
}

#[tokio::test]
async fn create_existing_captures_identity() {
    let (client, _) = client(include_str!(
        "../src/transport/fixtures/authorize_account_master.json"
    ))
    .await;
    let created = client
        .buckets()
        .create("example-bucket", BucketCreate::default())
        .await
        .unwrap();
    assert!(created.existed);
    assert_fixture_identity(&created.bucket);
}

#[tokio::test]
async fn create_new_captures_identity() {
    let (client, mock) = client(include_str!(
        "../src/transport/fixtures/authorize_account_master.json"
    ))
    .await;
    mock.empty_list.store(true, Ordering::SeqCst);
    let created = client
        .buckets()
        .create("example-bucket", BucketCreate::default())
        .await
        .unwrap();
    assert!(!created.existed);
    assert_fixture_identity(&created.bucket);
    assert!(
        mock.calls
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .0
            .ends_with("b2_create_bucket")
    );
}

#[tokio::test]
async fn update_captures_identity() {
    let (client, _) = client(include_str!(
        "../src/transport/fixtures/authorize_account_master.json"
    ))
    .await;
    let bucket = client
        .buckets()
        .update(
            &BucketId::new("4a48fe8875c6214145260818").unwrap(),
            BucketUpdate::default(),
        )
        .await
        .unwrap();
    assert_fixture_identity(&bucket);
}

#[tokio::test]
async fn delete_response_has_no_identity_for_a_deleted_bucket() {
    let (client, _) = client(include_str!(
        "../src/transport/fixtures/authorize_account_master.json"
    ))
    .await;
    let deleted = client
        .buckets()
        .delete(&BucketId::new("4a48fe8875c6214145260818").unwrap())
        .await
        .unwrap();
    assert!(
        deleted.bucket_ref().is_none(),
        "a deleted bucket has no usable bound identity"
    );
}

#[test]
fn authorized_url_documents_identity_sources_and_permissions() {
    let docs = include_str!("../src/urls.rs");
    let spec = include_str!("../docs/product-specs/features/urls-native-download/spec.md");
    for text in [docs, spec] {
        assert!(text.contains("Bucket::bucket_ref"));
        assert!(text.contains("Client::allowed_bucket_ref"));
        assert!(text.contains("listBuckets"));
        assert!(text.contains("writeBuckets"));
        assert!(text.contains("shareFiles"));
        assert!(text.contains("named allowed bucket"));
    }
    let plan = include_str!("../docs/exec-plans/active/urls-native-download/plan.md");
    assert!(plan.contains("delete responses are excluded"));
}

#[test]
fn native_url_documents_a_raw_path_sending_recipe() {
    let docs = include_str!("../src/urls.rs");
    for required in [
        "ReqwestTransport",
        "execute_stream",
        "AsyncWriteExt",
        "raw-path sending recipe",
    ] {
        assert!(
            docs.contains(required),
            "native URL recipe omits {required}"
        );
    }
}

#[cfg(feature = "reqwest-backend")]
#[tokio::test]
async fn native_url_recipe_sends_exact_dot_segments_on_wire() {
    use b2_sdk::transport::{HostPolicy, ReqwestTransport};
    use b2_sdk::types::BucketName;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    if let Ok(address) = std::env::var("B2_NATIVE_URL_RECIPE_CHILD") {
        let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
            "fixtures/v4/authorize_account_single_bucket.json"
        ))
        .unwrap();
        fixture["apiInfo"]["storageApi"]["downloadUrl"] = format!("http://{address}").into();
        let mock = Arc::new(IdentityMock {
            auth: fixture,
            calls: Mutex::new(Vec::new()),
            empty_list: AtomicBool::new(false),
        });
        let client = Client::new(
            "id",
            "key",
            ClientOptions::new()
                .with_transport(mock)
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        let plain = client
            .urls()
            .download_url(&BucketName::new("example-bucket").unwrap(), "a/../b")
            .unwrap();
        let identity = client
            .allowed_bucket_ref(&BucketId::new("4a48fe8875c6214145260818").unwrap())
            .unwrap();
        let authorized = client
            .urls()
            .auth_url(&identity, "a/../b", Duration::from_secs(60), None)
            .await
            .unwrap();
        let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
        for url in [plain.as_str(), authorized.expose().as_str()] {
            let request = Request::get(url).body(Bytes::new()).unwrap();
            let response =
                tokio::time::timeout(Duration::from_secs(10), transport.execute_stream(request))
                    .await
                    .expect("native URL request timed out")
                    .unwrap();
            assert_eq!(response.status(), 200);
        }
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let mut targets = Vec::new();
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut data = [0; 4096];
            let count = socket.read(&mut data).unwrap_or(0);
            targets.push(
                String::from_utf8_lossy(&data[..count])
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_owned(),
            );
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
        targets
    });
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "native_url_recipe_sends_exact_dot_segments_on_wire",
            "--nocapture",
        ])
        .env("B2_NATIVE_URL_RECIPE_CHILD", address.to_string())
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .env_remove("HTTP_PROXY")
        .env_remove("http_proxy")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .output()
        .unwrap();
    if !output.status.success() {
        for _ in 0..2 {
            let _ = TcpStream::connect(address);
        }
    }
    let targets = server.join().unwrap();
    assert!(
        output.status.success(),
        "child failed: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        targets,
        [
            "GET /file/example-bucket/a/../b HTTP/1.1",
            "GET /file/example-bucket/a/../b?Authorization=test-token HTTP/1.1"
        ]
    );
}
