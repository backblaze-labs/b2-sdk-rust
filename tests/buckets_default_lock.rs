#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
#![allow(clippy::field_reassign_with_default)]

use b2_sdk::buckets::default_lock::{DefaultRetention, RetentionPeriod};
use b2_sdk::types::RetentionMode;
use serde_json::json;

#[test]
fn bucket_default_lock_r2_serde_update_body_and_create_omits_retention() {
    let retention =
        DefaultRetention::new(RetentionMode::Compliance, RetentionPeriod::Days(7)).unwrap();
    let value = json!({"mode":"compliance","period":{"duration":7,"unit":"days"}});
    assert_eq!(serde_json::to_value(&retention).unwrap(), value);
    let decoded: DefaultRetention = serde_json::from_value(value).unwrap();
    assert_eq!(decoded, retention);
    assert!(serde_json::from_value::<DefaultRetention>(json!({"mode":"compliance"})).is_err());
    assert!(
        serde_json::from_value::<DefaultRetention>(json!({"period":{"duration":1,"unit":"days"}}))
            .is_err()
    );
}
#[test]
fn bucket_default_lock_r5_invalid_period_rejected() {
    for period in [RetentionPeriod::Days(0), RetentionPeriod::Years(0)] {
        assert_eq!(
            DefaultRetention::new(RetentionMode::Governance, period)
                .unwrap_err()
                .kind(),
            b2_sdk::ErrorKind::InvalidConfig
        );
    }
}

use b2_sdk::buckets::default_lock::RetentionUpdate;
use b2_sdk::buckets::{BucketCreate, BucketUpdate};
#[test]
fn bucket_default_lock_r1_create_sends_file_lock_enabled() {
    let attrs = BucketCreate {
        file_lock_enabled: Some(true),
        ..Default::default()
    };
    let value = serde_json::to_value(attrs).unwrap();
    assert_eq!(value["fileLockEnabled"], true);
    assert!(value.get("defaultRetention").is_none());
    let false_attrs = BucketCreate {
        file_lock_enabled: Some(false),
        ..Default::default()
    };
    assert!(
        serde_json::to_value(false_attrs)
            .unwrap()
            .get("fileLockEnabled")
            .is_none()
    );
}
#[test]
fn bucket_default_lock_r3_keep_omits_clear_sends_null_mode() {
    let keep = serde_json::to_value(BucketUpdate::default()).unwrap();
    assert!(keep.get("defaultRetention").is_none());
    let clear = {
        let mut update = BucketUpdate::default();
        update.default_retention = RetentionUpdate::Clear;
        update
    };
    assert_eq!(
        serde_json::to_value(clear).unwrap()["defaultRetention"],
        json!({"mode":null})
    );
    let set = DefaultRetention::new(RetentionMode::Governance, RetentionPeriod::Years(2)).unwrap();
    let update = {
        let mut update = BucketUpdate::default();
        update.default_retention = RetentionUpdate::Set(set);
        update
    };
    assert_eq!(
        serde_json::to_value(update).unwrap()["defaultRetention"],
        json!({"mode":"governance","period":{"duration":2,"unit":"years"}})
    );
}

#[test]
fn bucket_default_lock_r4_parses_compliance_null_hidden_unknown() {
    use b2_sdk::buckets::default_lock::FileLockRead;
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/v4/list_buckets_full_settings.json")).unwrap();
    let base = fixture["buckets"][0].clone();
    let bucket = |envelope: serde_json::Value| {
        let mut value = base.clone();
        value["fileLockConfiguration"] = envelope;
        serde_json::from_value::<b2_sdk::buckets::Bucket>(value).unwrap()
    };
    let value = bucket(
        json!({"isClientAuthorizedToRead":true,"value":{"isFileLockEnabled":true,"defaultRetention":{"mode":"compliance","period":{"duration":7,"unit":"days"}}}}),
    );
    let FileLockRead::Visible(config) = value.typed_file_lock_configuration().unwrap() else {
        panic!("expected visible")
    };
    assert!(config.is_file_lock_enabled);
    assert_eq!(
        config.default_retention.unwrap().mode(),
        &RetentionMode::Compliance
    );
    for default in [
        json!({"mode":null,"period":null}),
        json!({"mode":"governance","period":{"duration":7,"unit":null}}),
    ] {
        let value = bucket(
            json!({"isClientAuthorizedToRead":true,"value":{"isFileLockEnabled":true,"defaultRetention":default}}),
        );
        let FileLockRead::Visible(config) = value.typed_file_lock_configuration().unwrap() else {
            panic!("expected visible")
        };
        assert!(config.default_retention.is_none());
    }
    let value = bucket(json!({"isClientAuthorizedToRead":false,"value":null}));
    assert!(matches!(
        value.typed_file_lock_configuration().unwrap(),
        FileLockRead::Hidden
    ));
    let value = bucket(
        json!({"isClientAuthorizedToRead":true,"value":{"isFileLockEnabled":true,"defaultRetention":{"mode":"future","period":{"duration":7,"unit":"years"}}}}),
    );
    let FileLockRead::Visible(config) = value.typed_file_lock_configuration().unwrap() else {
        panic!("expected visible")
    };
    assert_eq!(
        config.default_retention.unwrap().mode(),
        &RetentionMode::Unknown("future".into())
    );
}

use b2_sdk::transport::{BoxFuture, HttpTransport, Simulator, TransportError};
use b2_sdk::{Client, ClientOptions};
use bytes::Bytes;
use http::{Request, Response};
use serde_json::Value;
use std::sync::{Arc, Mutex};
#[derive(Debug)]
struct Capture {
    simulator: Simulator,
    calls: Mutex<Vec<(String, Value)>>,
    hidden: Mutex<bool>,
    fail_list: Mutex<bool>,
    fail_list_status: Mutex<u16>,
    fail_update: Mutex<bool>,
}
impl HttpTransport for Capture {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let path = request.uri().path().to_owned();
        if !path.ends_with("b2_authorize_account") {
            self.calls.lock().unwrap().push((
                path.clone(),
                serde_json::from_slice(request.body()).unwrap(),
            ));
        }
        if path.ends_with("b2_update_bucket") && *self.fail_update.lock().unwrap() {
            return Box::pin(async {
                Ok(Response::builder()
                    .status(400)
                    .body(Bytes::from_static(
                        br#"{"code":"file_lock_not_enabled","message":"Object Lock not enabled"}"#,
                    ))
                    .unwrap())
            });
        }
        if path.ends_with("b2_list_buckets") {
            if *self.fail_list.lock().unwrap() {
                let status = *self.fail_list_status.lock().unwrap();
                return Box::pin(async move {
                    let body = if status == 503 {
                        br#"{"code":"service_unavailable","message":"retry"}"#.as_slice()
                    } else {
                        br#"{"code":"access_denied","message":"denied"}"#.as_slice()
                    };
                    Ok(Response::builder()
                        .status(status)
                        .body(Bytes::copy_from_slice(body))
                        .unwrap())
                });
            }
            if *self.hidden.lock().unwrap() {
                return Box::pin(async move {
                    let response = self.simulator.execute(request).await?;
                    let mut body: Value = serde_json::from_slice(response.body()).unwrap();
                    body["buckets"][0]["fileLockConfiguration"] =
                        json!({"isClientAuthorizedToRead":false,"value":null});
                    Ok(Response::new(Bytes::from(body.to_string())))
                });
            }
        }
        self.simulator.execute(request)
    }
}
async fn setup() -> (Client, Arc<Capture>) {
    let transport = Arc::new(Capture {
        simulator: Simulator::new(),
        calls: Mutex::new(Vec::new()),
        hidden: Mutex::new(false),
        fail_list: Mutex::new(false),
        fail_list_status: Mutex::new(403),
        fail_update: Mutex::new(false),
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
    (client, transport)
}
#[tokio::test]
async fn object_lock_simulator_create_and_retention_updates() {
    use b2_sdk::buckets::default_lock::FileLockRead;
    let (client, capture) = setup().await;
    let created = client
        .buckets()
        .create(
            "lock-test",
            BucketCreate {
                file_lock_enabled: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .bucket;
    let FileLockRead::Visible(lock) = created.typed_file_lock_configuration().unwrap() else {
        panic!("lock settings absent")
    };
    assert!(lock.is_file_lock_enabled);
    let body = capture
        .calls
        .lock()
        .unwrap()
        .iter()
        .find(|(path, _)| path.ends_with("b2_create_bucket"))
        .unwrap()
        .1
        .clone();
    assert_eq!(body["fileLockEnabled"], true);
    assert!(body.get("defaultRetention").is_none());
    let retention =
        DefaultRetention::new(RetentionMode::Governance, RetentionPeriod::Days(7)).unwrap();
    let updated = client
        .buckets()
        .update(&created.bucket_id, {
            let mut update = BucketUpdate::default();
            update.default_retention = RetentionUpdate::Set(retention.clone());
            update
        })
        .await
        .unwrap();
    let FileLockRead::Visible(lock) = updated.typed_file_lock_configuration().unwrap() else {
        panic!("lock settings absent")
    };
    assert_eq!(lock.default_retention, Some(retention));
    let cleared = client
        .buckets()
        .update(&created.bucket_id, {
            let mut update = BucketUpdate::default();
            update.default_retention = RetentionUpdate::Clear;
            update
        })
        .await
        .unwrap();
    let FileLockRead::Visible(lock) = cleared.typed_file_lock_configuration().unwrap() else {
        panic!("lock settings absent")
    };
    assert!(lock.default_retention.is_none());
}

#[tokio::test]
async fn bucket_default_lock_r6_no_disable_and_locked_update_omits_flag() {
    let (client, capture) = setup().await;
    let locked = client
        .buckets()
        .create(
            "already-locked",
            BucketCreate {
                file_lock_enabled: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .bucket;
    capture.calls.lock().unwrap().clear();
    client
        .buckets()
        .update(&locked.bucket_id, {
            let mut update = BucketUpdate::default();
            update.file_lock_enabled = Some(true);
            update
        })
        .await
        .unwrap();
    {
        let calls = capture.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].0.ends_with("b2_list_buckets"));
        assert!(calls[1].0.ends_with("b2_update_bucket"));
        assert!(calls[1].1.get("fileLockEnabled").is_none());
    }
    capture.calls.lock().unwrap().clear();
    client
        .buckets()
        .update(&locked.bucket_id, {
            let mut update = BucketUpdate::default();
            update.file_lock_enabled = Some(false);
            update
        })
        .await
        .unwrap();
    let calls = capture.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].1.get("fileLockEnabled").is_none());
}
#[tokio::test]
async fn object_lock_enable_reads_unlocked_and_sends_true() {
    use b2_sdk::buckets::default_lock::FileLockRead;
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("enable-lock");
    let bucket = client
        .buckets()
        .update(&id, {
            let mut update = BucketUpdate::default();
            update.file_lock_enabled = Some(true);
            update
        })
        .await
        .unwrap();
    let FileLockRead::Visible(lock) = bucket.typed_file_lock_configuration().unwrap() else {
        panic!("lock state absent")
    };
    assert!(lock.is_file_lock_enabled);
    let calls = capture.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].1["bucketId"], id.as_str());
    assert_eq!(calls[1].1["fileLockEnabled"], true);
    assert_eq!(calls[1].1["ifRevisionIs"], 1);
}

#[tokio::test]
async fn object_lock_hidden_or_failed_read_prevents_enable_update() {
    for hidden in [true, false] {
        let (client, capture) = setup().await;
        let id = capture.simulator.seed("lock-hidden");
        if hidden {
            *capture.hidden.lock().unwrap() = true;
        } else {
            *capture.fail_list.lock().unwrap() = true;
        }
        let error = client
            .buckets()
            .update(&id, {
                let mut update = BucketUpdate::default();
                update.file_lock_enabled = Some(true);
                update
            })
            .await
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::ObjectLockUnreadable);
        let calls = capture.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].0.ends_with("b2_list_buckets"));
    }
}
#[tokio::test]
async fn bucket_default_lock_r7_service_error_code() {
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("lock-service-error");
    *capture.fail_update.lock().unwrap() = true;
    let retention =
        DefaultRetention::new(RetentionMode::Governance, RetentionPeriod::Days(1)).unwrap();
    let error = client
        .buckets()
        .update(&id, {
            let mut update = BucketUpdate::default();
            update.default_retention = RetentionUpdate::Set(retention);
            update
        })
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Api);
    assert_eq!(error.b2_code(), Some("file_lock_not_enabled"));
    assert!(error.to_string().contains("Object Lock not enabled"));
    assert!(
        capture
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|(path, _)| !path.ends_with("b2_update_file_retention"))
    );
}
#[tokio::test]
async fn deserialized_invalid_retention_is_rejected_before_transport() {
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("invalid-retention");
    for raw in [
        json!({"mode":"governance","period":{"unit":"days","duration":0}}),
        json!({"mode":"future","period":{"unit":"days","duration":1}}),
    ] {
        let value: DefaultRetention = serde_json::from_value(raw).unwrap();
        let error = client
            .buckets()
            .update(&id, {
                let mut update = BucketUpdate::default();
                update.default_retention = RetentionUpdate::Set(value);
                update
            })
            .await
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    }
    assert!(capture.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn object_lock_enable_honors_caller_revision() {
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("lock-stale");
    let error = client
        .buckets()
        .update(&id, {
            let mut update = BucketUpdate::default();
            update.file_lock_enabled = Some(true);
            update.if_revision_is = Some(0);
            update
        })
        .await
        .unwrap_err();
    assert!(error.is_conflict());
    {
        let calls = capture.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].1["ifRevisionIs"], 0);
    }
    let bucket = client.buckets().get("lock-stale").await.unwrap();
    let b2_sdk::buckets::default_lock::FileLockRead::Visible(lock) =
        bucket.typed_file_lock_configuration().unwrap()
    else {
        panic!("expected lock state")
    };
    assert!(!lock.is_file_lock_enabled);
}

#[test]
fn bucket_update_documents_implicit_reads_and_revision_pinning() {
    let source = include_str!("../src/buckets/mod.rs");
    let field_docs = source
        .split("pub struct BucketUpdate")
        .nth(1)
        .unwrap()
        .split("pub file_lock_enabled")
        .next()
        .unwrap();
    for required in ["listBuckets", "readBucketRetentions", "ifRevisionIs"] {
        assert!(
            field_docs.contains(required),
            "file_lock_enabled docs omit {required}"
        );
    }
    let spec = include_str!("../docs/product-specs/features/bucket-crud/spec.md");
    assert!(spec.contains("read-modify-write paths can pin the observed revision"));
    let method_docs = source
        .split("/// Updates a bucket")
        .nth(1)
        .unwrap()
        .split("pub async fn update")
        .next()
        .unwrap();
    for required in [
        "listBuckets",
        "readBucketRetentions",
        "readBucketReplications",
        "ifRevisionIs",
    ] {
        assert!(
            method_docs.contains(required),
            "update docs omit {required}"
        );
    }
}

#[tokio::test]
async fn object_lock_read_failure_preserves_service_error_as_source() {
    use std::error::Error as _;
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("lock-read-source");
    *capture.fail_list.lock().unwrap() = true;
    let error = client
        .buckets()
        .update(&id, {
            let mut update = BucketUpdate::default();
            update.file_lock_enabled = Some(true);
            update
        })
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ObjectLockUnreadable);
    let source = error
        .source()
        .and_then(|source| source.downcast_ref::<b2_sdk::Error>())
        .expect("original B2 error retained");
    assert_eq!(
        (source.status(), source.b2_code()),
        (Some(403), Some("access_denied"))
    );
    assert!(
        capture
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|(path, _)| !path.ends_with("b2_update_bucket"))
    );
}

#[test]
fn bucket_update_breaking_migration_is_documented() {
    let changelog = include_str!("../CHANGELOG.md");
    assert!(
        changelog.lines().any(|line| {
            [
                "**Breaking:**",
                "BucketUpdate",
                "BucketUpdate::default()",
                "assign the fields you need",
                "unstable-data-plane",
            ]
            .iter()
            .all(|m| line.contains(m))
        }),
        "missing migration notice"
    );
}

#[tokio::test(start_paused = true)]
async fn object_lock_read_failure_preserves_transient_retry_classification() {
    use std::error::Error as _;
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("lock-transient-read");
    *capture.fail_list.lock().unwrap() = true;
    *capture.fail_list_status.lock().unwrap() = 503;
    let error = client
        .buckets()
        .update(&id, {
            let mut update = BucketUpdate::default();
            update.file_lock_enabled = Some(true);
            update
        })
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ObjectLockUnreadable);
    assert!(!error.is_retryable());
    let source = error
        .source()
        .and_then(|source| source.downcast_ref::<b2_sdk::Error>())
        .expect("original B2 error retained");
    assert_eq!(
        (source.status(), source.b2_code()),
        (Some(503), Some("service_unavailable"))
    );
    assert!(source.is_retryable());
    assert!(
        capture
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|(path, _)| !path.ends_with("b2_update_bucket"))
    );
}
