//! SSE-B2 public and wire contracts.
#![allow(clippy::field_reassign_with_default)]

use b2_sdk::types::EncryptionAlgorithm;

#[test]
fn algorithm_wire_string() {
    assert_eq!(
        serde_json::to_string(&EncryptionAlgorithm::Aes256).unwrap(),
        "\"AES256\""
    );
    assert_eq!(
        serde_json::from_str::<EncryptionAlgorithm>("\"AES256\"").unwrap(),
        EncryptionAlgorithm::Aes256
    );
}

#[test]
fn algorithm_unknown_roundtrip() {
    let algorithm = serde_json::from_str::<EncryptionAlgorithm>("\"FUTURE\"").unwrap();
    assert_eq!(algorithm, EncryptionAlgorithm::Unknown("FUTURE".into()));
    assert_eq!(serde_json::to_string(&algorithm).unwrap(), "\"FUTURE\"");
}

#[test]
fn file_info_encryption_parsing() {
    use b2_sdk::types::Encryption;
    for value in [
        serde_json::json!({}),
        serde_json::json!({"mode":null,"algorithm":null}),
        serde_json::json!({"mode":"","algorithm":null}),
        serde_json::json!({"mode":"none"}),
    ] {
        assert_eq!(
            serde_json::from_value::<Encryption>(value).unwrap(),
            Encryption::None
        );
    }
    assert_eq!(
        serde_json::from_value::<Encryption>(
            serde_json::json!({"mode":"SSE-B2","algorithm":"AES256"})
        )
        .unwrap(),
        Encryption::SseB2(EncryptionAlgorithm::Aes256)
    );
    assert_eq!(
        serde_json::from_value::<Encryption>(
            serde_json::json!({"mode":"SSE-C","algorithm":"FUTURE"})
        )
        .unwrap(),
        Encryption::SseC(EncryptionAlgorithm::Unknown("FUTURE".into()))
    );
    assert_eq!(
        serde_json::from_value::<Encryption>(serde_json::json!({"mode":"FUTURE","algorithm":null}))
            .unwrap(),
        Encryption::Unknown("FUTURE".into())
    );
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn file_info_exposes_typed_encryption_and_redacts_fingerprint() {
    use b2_sdk::types::Encryption;
    let mut value: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/v4/upload_file.json")).unwrap();
    value["serverSideEncryption"] = serde_json::json!({"mode":"SSE-C","algorithm":"AES256","customerKeyMd5":"fingerprint-canary"});
    let info: b2_sdk::files::FileInfo = serde_json::from_value(value).unwrap();
    assert_eq!(
        info.version.server_side_encryption.as_deref(),
        Some(&Encryption::SseC(EncryptionAlgorithm::Aes256))
    );
    let metadata = info.server_side_encryption.unwrap();
    assert_eq!(
        metadata.encryption,
        Encryption::SseC(EncryptionAlgorithm::Aes256)
    );
    assert!(!format!("{metadata:?}").contains("fingerprint-canary"));
}

#[test]
fn bucket_default_encryption_envelope_parsing() {
    use b2_sdk::types::{Encryption, bucket::Bucket};
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/v4/list_buckets_full_settings.json")).unwrap();
    let mut value = fixture["buckets"][0].clone();
    value["defaultServerSideEncryption"] = serde_json::json!({"isClientAuthorizedToRead":true,"value":{"mode":"SSE-B2","algorithm":"AES256"}});
    let bucket: Bucket = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(
        bucket.default_server_side_encryption.as_ref(),
        Some(&Encryption::SseB2(EncryptionAlgorithm::Aes256))
    );
    for envelope in [
        serde_json::json!({"isClientAuthorizedToRead":false,"value":null}),
        serde_json::json!({"isClientAuthorizedToRead":true,"value":{"mode":null,"algorithm":null}}),
    ] {
        value["defaultServerSideEncryption"] = envelope;
        let bucket: Bucket = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(bucket.default_server_side_encryption, None);
    }
}

#[test]
fn bucket_default_sse_b2_body_and_omission() {
    use b2_sdk::buckets::{BucketCreate, BucketUpdate};
    use b2_sdk::types::DefaultServerSideEncryption;
    let create = BucketCreate {
        default_server_side_encryption: Some(DefaultServerSideEncryption::sse_b2()),
        ..Default::default()
    };
    assert_eq!(
        serde_json::to_value(create).unwrap()["defaultServerSideEncryption"],
        serde_json::json!({"mode":"SSE-B2","algorithm":"AES256"})
    );
    let update = {
        let mut update = BucketUpdate::default();
        update.default_server_side_encryption = Some(DefaultServerSideEncryption::sse_b2());
        update
    };
    assert_eq!(
        serde_json::to_value(update).unwrap()["defaultServerSideEncryption"],
        serde_json::json!({"mode":"SSE-B2","algorithm":"AES256"})
    );
    assert!(
        serde_json::to_value(BucketUpdate::default())
            .unwrap()
            .get("defaultServerSideEncryption")
            .is_none()
    );
}

#[cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
mod upload_contracts {
    use b2_sdk::transport::{BoxFuture, HttpTransport, RequestBody, Simulator, TransportError};
    use b2_sdk::{Client, ClientOptions, UploadOptions};
    use bytes::Bytes;
    use http::{Request, Response};
    use std::sync::{Arc, Mutex};
    #[derive(Debug)]
    struct Capture {
        sim: Simulator,
        starts: Mutex<Vec<serde_json::Value>>,
        uploads: Mutex<Vec<http::HeaderMap>>,
    }
    impl HttpTransport for Capture {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            if request.uri().path().ends_with("b2_start_large_file") {
                self.starts
                    .lock()
                    .unwrap()
                    .push(serde_json::from_slice(request.body()).unwrap());
            }
            self.sim.execute(request)
        }
        fn execute_upload(
            &self,
            request: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.uploads.lock().unwrap().push(request.headers().clone());
            self.sim.execute_upload(request)
        }
    }
    async fn setup() -> (Client, b2_sdk::types::BucketId, Arc<Capture>) {
        let sim = Simulator::new();
        let bucket = sim.seed("sse-b2-tests");
        let capture = Arc::new(Capture {
            sim,
            starts: Mutex::new(Vec::new()),
            uploads: Mutex::new(Vec::new()),
        });
        let client = Client::new(
            "id",
            "simulator-key",
            ClientOptions::new()
                .with_transport(capture.clone())
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        (client, bucket, capture)
    }
    #[tokio::test]
    async fn upload_sends_sse_b2_header() {
        let (client, bucket, capture) = setup().await;
        client
            .files()
            .upload(
                &bucket,
                "small",
                Bytes::from_static(b"abc"),
                UploadOptions::default().with_sse_b2(),
            )
            .await
            .unwrap();
        let uploads = capture.uploads.lock().unwrap();
        assert_eq!(uploads.len(), 1);
        assert_eq!(uploads[0]["x-bz-server-side-encryption"], "AES256");
    }
    #[tokio::test]
    async fn start_large_file_body_has_sse_b2_and_parts_do_not() {
        let (client, bucket, capture) = setup().await;
        client
            .files()
            .upload(
                &bucket,
                "large",
                Bytes::from(vec![1; 5_000_001]),
                UploadOptions::default()
                    .with_part_size(5_000_000)
                    .with_sse_b2(),
            )
            .await
            .unwrap();
        assert_eq!(
            capture.starts.lock().unwrap()[0]["serverSideEncryption"],
            serde_json::json!({"mode":"SSE-B2","algorithm":"AES256"})
        );
        let uploads = capture.uploads.lock().unwrap();
        assert_eq!(uploads.len(), 2);
        assert!(
            uploads
                .iter()
                .all(|headers| !headers.contains_key("x-bz-server-side-encryption"))
        );
    }
    #[tokio::test]
    async fn sse_b2_and_sse_c_conflict_rejected() {
        let (client, bucket, capture) = setup().await;
        let before = capture.sim.calls();
        let error = client
            .files()
            .upload(
                &bucket,
                "conflict",
                Bytes::from_static(b"abc"),
                UploadOptions::default()
                    .with_sse_b2()
                    .with_customer_key(b2_sdk::encryption::SseCustomerKey::new([7; 32])),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
        assert_eq!(capture.sim.calls(), before);
    }
    #[tokio::test]
    async fn typed_sse_b2_marker_sets_encryption() {
        let (client, bucket, capture) = setup().await;
        client
            .files()
            .upload(
                &bucket,
                "typed",
                Bytes::from_static(b"abc"),
                UploadOptions::default().with_encryption(b2_sdk::encryption::SseB2),
            )
            .await
            .unwrap();
        assert_eq!(
            capture.uploads.lock().unwrap()[0]["x-bz-server-side-encryption"],
            "AES256"
        );
    }
    #[tokio::test]
    async fn no_option_sends_no_encryption() {
        let (client, bucket, capture) = setup().await;
        client
            .files()
            .upload(
                &bucket,
                "small",
                Bytes::from_static(b"abc"),
                UploadOptions::default(),
            )
            .await
            .unwrap();
        assert!(!capture.uploads.lock().unwrap()[0].contains_key("x-bz-server-side-encryption"));
    }
}

#[cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
#[tokio::test]
async fn simulator_inherits_and_reports_bucket_sse_b2() {
    use b2_sdk::buckets::BucketUpdate;
    use b2_sdk::transport::Simulator;
    use b2_sdk::types::{DefaultServerSideEncryption, Encryption};
    use b2_sdk::{Client, ClientOptions, UploadOptions};
    use std::sync::Arc;
    let sim = Simulator::new();
    let bucket = sim.seed("sseb2-inheritance");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let updated = client
        .buckets()
        .update(&bucket, {
            let mut update = BucketUpdate::default();
            update.default_server_side_encryption = Some(DefaultServerSideEncryption::sse_b2());
            update
        })
        .await
        .unwrap();
    assert_eq!(
        updated.default_server_side_encryption.as_ref(),
        Some(&Encryption::SseB2(EncryptionAlgorithm::Aes256))
    );
    let file = client
        .files()
        .upload(
            &bucket,
            "inherited",
            bytes::Bytes::from_static(b"abc"),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        file.server_side_encryption.as_deref(),
        Some(&Encryption::SseB2(EncryptionAlgorithm::Aes256))
    );
    let info = client.files().info_by_id(&file.file_id).await.unwrap();
    assert_eq!(
        info.server_side_encryption.unwrap().encryption,
        Encryption::SseB2(EncryptionAlgorithm::Aes256)
    );
}
#[cfg(feature = "simulator")]
#[tokio::test]
async fn simulator_rejects_invalid_sse_b2_algorithm() {
    use b2_sdk::transport::{HttpTransport, Simulator};
    let sim = Simulator::new();
    let bucket = sim.seed("sseb2-invalid");
    let request = http::Request::post("/b2api/v4/b2_start_large_file").header("authorization", "simulator-token")
        .body(bytes::Bytes::from(serde_json::json!({"bucketId":bucket,"fileName":"bad","serverSideEncryption":{"mode":"SSE-B2","algorithm":"UNKNOWN"}}).to_string())).unwrap();
    let response = sim.execute(request).await.unwrap();
    assert_eq!(response.status(), http::StatusCode::BAD_REQUEST);
}

#[test]
fn unknown_algorithm_rejected_for_bucket_default() {
    use b2_sdk::types::{DefaultServerSideEncryption, Encryption};
    let error = DefaultServerSideEncryption::try_from(Encryption::SseB2(
        EncryptionAlgorithm::Unknown("FUTURE".into()),
    ))
    .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
}

#[test]
fn sse_b2_types_send_sync() {
    fn check<T: Clone + std::fmt::Debug + Send + Sync>() {}
    #[cfg(feature = "unstable-data-plane")]
    check::<b2_sdk::encryption::SseB2>();
    #[cfg(feature = "unstable-data-plane")]
    check::<b2_sdk::encryption::EncryptionRequest>();
    check::<b2_sdk::types::DefaultServerSideEncryption>();
    check::<b2_sdk::types::Encryption>();
}

#[cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
#[tokio::test]
async fn encryption_error_classified_no_mode_fallback() {
    use b2_sdk::transport::{BoxFuture, HttpTransport, RequestBody, Simulator, TransportError};
    use b2_sdk::{Client, ClientOptions, UploadOptions};
    use bytes::Bytes;
    use http::{Request, Response};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    #[derive(Debug)]
    struct Reject {
        sim: Simulator,
        calls: AtomicUsize,
    }
    impl HttpTransport for Reject {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.sim.execute(request)
        }
        fn execute_upload(
            &self,
            request: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            assert_eq!(request.headers()["x-bz-server-side-encryption"], "AES256");
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(Response::builder()
                    .status(400)
                    .header("x-bz-request-id", "req-encryption")
                    .body(Bytes::from_static(
                        br#"{"status":400,"code":"bad_encryption","message":"invalid encryption"}"#,
                    ))
                    .unwrap())
            })
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("sseb2-error");
    let transport = Arc::new(Reject {
        sim,
        calls: AtomicUsize::new(0),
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
    let error = client
        .files()
        .upload(
            &bucket,
            "file",
            Bytes::from_static(b"abc"),
            UploadOptions::default().with_sse_b2(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(400));
    assert_eq!(error.b2_code(), Some("bad_encryption"));
    assert_eq!(error.request_id(), Some("req-encryption"));
    assert!(!error.is_retryable());
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
}

#[cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
#[tokio::test]
async fn bucket_update_omits_default_when_unset() {
    use b2_sdk::buckets::BucketUpdate;
    use b2_sdk::transport::Simulator;
    use b2_sdk::types::{DefaultServerSideEncryption, Encryption};
    use b2_sdk::{Client, ClientOptions};
    use std::sync::Arc;
    let sim = Simulator::new();
    let bucket = sim.seed("sseb2-keep");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    client
        .buckets()
        .update(&bucket, {
            let mut update = BucketUpdate::default();
            update.default_server_side_encryption = Some(DefaultServerSideEncryption::sse_b2());
            update
        })
        .await
        .unwrap();
    let updated = client
        .buckets()
        .update(&bucket, BucketUpdate::default())
        .await
        .unwrap();
    assert_eq!(
        updated.default_server_side_encryption.as_ref(),
        Some(&Encryption::SseB2(EncryptionAlgorithm::Aes256))
    );
}

#[cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
#[tokio::test]
async fn per_upload_encryption_overrides_bucket_default() {
    use b2_sdk::buckets::BucketUpdate;
    use b2_sdk::transport::Simulator;
    use b2_sdk::types::{DefaultServerSideEncryption, Encryption};
    use b2_sdk::{Client, ClientOptions, UploadOptions};
    use std::sync::Arc;
    let sim = Simulator::new();
    let bucket = sim.seed("sseb2-override");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    client
        .buckets()
        .update(&bucket, {
            let mut update = BucketUpdate::default();
            update.default_server_side_encryption = Some(DefaultServerSideEncryption::sse_b2());
            update
        })
        .await
        .unwrap();
    let file = client
        .files()
        .upload(
            &bucket,
            "override",
            bytes::Bytes::from_static(b"abc"),
            UploadOptions::default()
                .with_customer_key(b2_sdk::encryption::SseCustomerKey::new([7; 32])),
        )
        .await
        .unwrap();
    assert_eq!(
        file.server_side_encryption.as_deref(),
        Some(&Encryption::SseC(EncryptionAlgorithm::Aes256))
    );
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn simulator_bucket_encryption_uses_authorization_envelope_on_wire() {
    use b2_sdk::transport::{HttpTransport, Simulator};
    let sim = Simulator::new();
    let bucket = sim.seed("sseb2-envelope");
    let request = http::Request::post("/b2api/v4/b2_update_bucket")
        .header("authorization", "simulator-token")
        .body(bytes::Bytes::from(
            serde_json::json!({
                "bucketId": bucket,
                "defaultServerSideEncryption": {"mode":"SSE-B2", "algorithm":"AES256"}
            })
            .to_string(),
        ))
        .unwrap();
    let response = sim.execute(request).await.unwrap();
    assert_eq!(response.status(), http::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(
        body["defaultServerSideEncryption"],
        serde_json::json!({
            "isClientAuthorizedToRead": true,
            "value": {"mode":"SSE-B2", "algorithm":"AES256"}
        })
    );
}

#[cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
#[tokio::test]
async fn sse_b2_rejects_oversized_file_info_before_upload_or_start() {
    use b2_sdk::transport::Simulator;
    use b2_sdk::{Client, ClientOptions, UploadOptions};
    use std::sync::Arc;
    let sim = Simulator::new();
    let bucket = sim.seed("sseb2-info-limit");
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
    for length in [1, 5_000_001] {
        let before = sim.calls();
        let result = client
            .files()
            .upload(
                &bucket,
                "file",
                bytes::Bytes::from(vec![0; length]),
                UploadOptions::default()
                    .with_part_size(5_000_000)
                    .with_sse_b2()
                    .with_file_info("key", "v".repeat(3000)),
            )
            .await;
        assert!(
            matches!(result, Err(ref error) if error.kind() == b2_sdk::ErrorKind::InvalidConfig)
        );
        assert_eq!(sim.calls(), before);
    }
}

#[cfg(feature = "unstable-data-plane")]
#[test]
#[allow(deprecated)]
fn encryption_metadata_keeps_legacy_fields_during_migration() {
    let metadata: b2_sdk::files::EncryptionMetadata =
        serde_json::from_value(serde_json::json!({"mode":"SSE-B2", "algorithm":"AES256"})).unwrap();
    assert_eq!(metadata.mode.as_deref(), Some("SSE-B2"));
    assert_eq!(metadata.algorithm.as_deref(), Some("AES256"));
    assert_eq!(
        metadata.encryption,
        b2_sdk::types::Encryption::SseB2(EncryptionAlgorithm::Aes256)
    );
}

#[test]
fn encryption_migration_changelog_marks_breaking_bucket_changes() {
    let changelog = include_str!("../CHANGELOG.md");
    assert!(
        changelog.lines().any(|line| {
            ["**Breaking:**", "BucketUpdate", "deprecated"]
                .iter()
                .all(|m| line.contains(m))
        }),
        "missing migration notice"
    );
}

#[cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
#[tokio::test]
async fn sse_b2_secure_header_limit_has_inclusive_boundary() {
    use b2_sdk::transport::Simulator;
    use b2_sdk::{Client, ClientOptions, UploadOptions};
    use std::sync::Arc;
    let sim = Simulator::new();
    let bucket = sim.seed("sseb2-info-boundary");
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
    // File-name header name (14), value (4), info-header name (11), and info value.
    for (length, accepted) in [(2019, true), (2020, false)] {
        let before = sim.calls();
        let result = client
            .files()
            .upload(
                &bucket,
                "file",
                bytes::Bytes::from_static(b"x"),
                UploadOptions::default()
                    .with_sse_b2()
                    .with_file_info("k", "v".repeat(length)),
            )
            .await;
        assert_eq!(result.is_ok(), accepted);
        if !accepted {
            assert_eq!(sim.calls(), before);
        }
    }
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn unknown_readback_cannot_become_a_bucket_write_or_send_a_request() {
    use b2_sdk::transport::Simulator;
    use b2_sdk::types::{DefaultServerSideEncryption, Encryption};
    use b2_sdk::{Client, ClientOptions};
    use std::sync::Arc;
    let sim = Simulator::new();
    let _client = Client::new(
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
    let wire = serde_json::json!({"mode":"SSE-B2", "algorithm":"AES512"});
    let readback: Encryption = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&readback).unwrap(), wire);
    assert!(matches!(DefaultServerSideEncryption::try_from(readback),
        Err(ref error) if error.kind() == b2_sdk::ErrorKind::InvalidConfig));
    assert_eq!(sim.calls(), before);
}
