//! Tests for `bucket-crud` (R1–R10), driven through the real `Client` against a scripted transport.

#![allow(clippy::field_reassign_with_default)]

use super::*;
use crate::client::ClientOptions;
use crate::transport::{BoxFuture, HttpTransport, TransportError};
use http::{Request, Response, StatusCode};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const MASTER: &str = include_str!("../../tests/fixtures/v4/authorize_account_master.json");
const SINGLE: &str = include_str!("../../tests/fixtures/v4/authorize_account_single_bucket.json");
const MULTI: &str = include_str!("../../tests/fixtures/v4/authorize_account_multi_bucket.json");
const CREATE: &str = include_str!("../../tests/fixtures/v4/create_bucket.json");
const LIST_SNAPSHOT: &str = include_str!("../../tests/fixtures/v4/list_buckets_snapshot.json");
const LIST_FULL: &str = include_str!("../../tests/fixtures/v4/list_buckets_full_settings.json");
const LIST_ONE: &str = include_str!("../../tests/fixtures/v4/list_buckets.json");
const CONFLICT: &str = include_str!("../../tests/fixtures/v4/update_bucket_conflict.json");
const NON_EMPTY: &str = include_str!("../../tests/fixtures/v4/delete_bucket_non_empty.json");
const EMPTY_LIST: &str = r#"{"buckets": []}"#;
const EXPIRED: &str = r#"{"status":401,"code":"expired_auth_token","message":"expired"}"#;

/// Scripted transport: serves a fixed authorize body, replays queued API responses in order and
/// records every API call as `(endpoint, request body)`.
#[derive(Debug)]
struct Mock {
    authorize: String,
    api: Mutex<VecDeque<(u16, String)>>,
    calls: Mutex<Vec<(String, Value)>>,
    authorizes: AtomicUsize,
}

#[derive(Debug, Clone)]
struct Handle(Arc<Mock>);

impl HttpTransport for Handle {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let m = &self.0;
        let path = request.uri().path().to_string();
        let (status, body) = if path.ends_with("b2_authorize_account") {
            m.authorizes.fetch_add(1, Ordering::SeqCst);
            (200, m.authorize.clone())
        } else {
            let endpoint = path.rsplit('/').next().unwrap().to_string();
            let body = serde_json::from_slice(request.body()).unwrap();
            m.calls.lock().unwrap().push((endpoint, body));
            m.api.lock().unwrap().pop_front().expect("unscripted call")
        };
        let mut r = Response::new(Bytes::from(body));
        *r.status_mut() = StatusCode::from_u16(status).unwrap();
        Box::pin(std::future::ready(Ok(r)))
    }
}

async fn setup(authorize: &str, api: &[(u16, &str)]) -> (BucketsClient, Handle) {
    let mock = Handle(Arc::new(Mock {
        authorize: authorize.to_string(),
        api: Mutex::new(api.iter().map(|(s, b)| (*s, b.to_string())).collect()),
        calls: Mutex::new(vec![]),
        authorizes: AtomicUsize::new(0),
    }));
    let client = Client::new(
        "000000000000000000000000",
        "app-key",
        ClientOptions::new().with_transport(Arc::new(mock.clone())),
    )
    .await
    .unwrap();
    (client.buckets(), mock)
}

fn calls(m: &Handle) -> Vec<(String, Value)> {
    m.0.calls.lock().unwrap().clone()
}

fn count(m: &Handle, endpoint: &str) -> usize {
    calls(m).iter().filter(|(e, _)| e == endpoint).count()
}

fn id() -> BucketId {
    BucketId::new("4a48fe8875c6214145260818").unwrap()
}

fn info(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[tokio::test]
async fn bucket_crud_r1_create_body_and_bucket_id() {
    let (b, m) = setup(MASTER, &[(200, EMPTY_LIST), (200, CREATE)]).await;
    let attrs = BucketCreate {
        bucket_info: Some(info(&[("team", "ai")])),
        ..Default::default()
    };
    let out = b.create("example-bucket", attrs).await.unwrap();
    assert_eq!(out.bucket.bucket_id.as_str(), "4a48fe8875c6214145260818");
    assert_eq!(out.bucket.revision, 1);
    let requests = calls(&m);
    assert_eq!(requests[0].0, "b2_list_buckets");
    assert_eq!(requests[0].1["bucketName"], "example-bucket");
    let (endpoint, body) = &requests[1];
    assert_eq!(endpoint, "b2_create_bucket");
    // Exactly the supplied fields: unset optional keys are omitted, the type defaults to private.
    assert_eq!(
        *body,
        json!({"accountId": "0123456789ab", "bucketName": "example-bucket",
               "bucketType": "allPrivate", "bucketInfo": {"team": "ai"}})
    );
}

#[tokio::test]
async fn bucket_crud_r2_existing_name_skips_create_and_update() {
    let (b, m) = setup(MASTER, &[(200, LIST_ONE)]).await;
    let out = b
        .create("example-bucket", BucketCreate::default())
        .await
        .unwrap();
    assert!(out.existed);
    assert_eq!(out.bucket.bucket_name, "example-bucket");
    assert_eq!(count(&m, "b2_list_buckets"), 1);
    assert_eq!(count(&m, "b2_create_bucket"), 0);
    assert_eq!(count(&m, "b2_update_bucket"), 0);
}

#[tokio::test]
async fn bucket_crud_r2_missing_name_lists_then_creates() {
    let (b, m) = setup(MASTER, &[(200, EMPTY_LIST), (200, CREATE)]).await;
    let out = b
        .create("example-bucket", BucketCreate::default())
        .await
        .unwrap();
    assert!(!out.existed);
    let seen: Vec<String> = calls(&m).into_iter().map(|(e, _)| e).collect();
    assert_eq!(seen, ["b2_list_buckets", "b2_create_bucket"]);
}

#[tokio::test]
async fn bucket_crud_r2_duplicate_name_race_is_surfaced_not_retried() {
    let dup = r#"{"status":409,"code":"duplicate_bucket_name","message":"in use"}"#;
    let (b, m) = setup(MASTER, &[(200, EMPTY_LIST), (409, dup)]).await;
    let err = b
        .create("example-bucket", BucketCreate::default())
        .await
        .unwrap_err();
    assert_eq!(err.b2_code(), Some("duplicate_bucket_name"));
    assert!(
        !err.is_conflict(),
        "duplicate name is not an update conflict"
    );
    assert_eq!(count(&m, "b2_create_bucket"), 1);
}

#[tokio::test]
async fn bucket_crud_r3_parses_snapshot_and_full_settings() {
    let (b, _) = setup(MASTER, &[(200, LIST_SNAPSHOT), (200, LIST_FULL)]).await;
    let snap = b.list(&BucketFilter::default()).await.unwrap();
    assert_eq!(snap[0].bucket_type, BucketType::Snapshot);
    let full = b.list(&BucketFilter::default()).await.unwrap().remove(0);
    assert_eq!(full.bucket_type, BucketType::AllPublic);
    assert_eq!(full.bucket_info.len(), 2);
    assert_eq!(full.cors_rules.len(), 1);
    assert_eq!(full.lifecycle_rules.len(), 1);
    assert_eq!(full.revision, 7);
    assert_eq!(
        full.default_server_side_encryption,
        Some(crate::types::Encryption::SseB2(
            crate::types::EncryptionAlgorithm::Aes256
        ))
    );
    let lock = full.file_lock_configuration.unwrap();
    assert!(lock.is_client_authorized_to_read);
    assert_eq!(lock.value.unwrap()["isFileLockEnabled"], true);
    let repl = full.replication_configuration.unwrap();
    assert!(!repl.is_client_authorized_to_read);
    assert!(repl.value.is_none());
}

#[tokio::test]
async fn bucket_crud_r3_list_sends_filters() {
    let (b, m) = setup(MASTER, &[(200, EMPTY_LIST)]).await;
    let filter = BucketFilter {
        bucket_types: Some(vec![BucketType::AllPublic, BucketType::Snapshot]),
        ..Default::default()
    };
    b.list(&filter).await.unwrap();
    assert_eq!(
        calls(&m)[0].1,
        json!({"accountId": "0123456789ab", "bucketTypes": ["allPublic", "snapshot"]})
    );
}

#[tokio::test]
async fn bucket_crud_r4_get_not_found_empty_and_other_name() {
    let (b, _) = setup(MASTER, &[(200, EMPTY_LIST), (200, LIST_ONE)]).await;
    assert!(b.get("example-bucket").await.unwrap_err().is_not_found());
    // The service returned a bucket, but not the one asked for.
    assert!(b.get("other-name").await.unwrap_err().is_not_found());
}

#[tokio::test]
async fn bucket_crud_r4_get_returns_exact_match() {
    let (b, m) = setup(MASTER, &[(200, LIST_ONE)]).await;
    assert_eq!(b.get("example-bucket").await.unwrap().revision, 2);
    assert_eq!(calls(&m)[0].1["bucketName"], "example-bucket");
}

fn single_field_updates() -> Vec<(&'static str, BucketUpdate, Value)> {
    vec![
        (
            "bucketType",
            {
                let mut update = BucketUpdate::default();
                update.bucket_type = Some(BucketType::AllPublic);
                update
            },
            json!("allPublic"),
        ),
        (
            "bucketInfo",
            {
                let mut update = BucketUpdate::default();
                update.bucket_info = Some(info(&[("a", "b")]));
                update
            },
            json!({"a": "b"}),
        ),
        (
            "corsRules",
            {
                let mut update = BucketUpdate::default();
                update.cors_rules = Some(vec![
                    json!({"corsRuleName": "validrule", "allowedOrigins": ["https"], "allowedOperations": ["b2_download_file_by_name"], "maxAgeSeconds": 60}),
                ]);
                update
            },
            json!([{"corsRuleName": "validrule", "allowedOrigins": ["https"], "allowedOperations": ["b2_download_file_by_name"], "maxAgeSeconds": 60}]),
        ),
        (
            "lifecycleRules",
            {
                let mut update = BucketUpdate::default();
                update.lifecycle_rules = Some(vec![
                    json!({"fileNamePrefix": "", "daysFromHidingToDeleting": 1}),
                ]);
                update
            },
            json!([{"fileNamePrefix": "", "daysFromHidingToDeleting": 1}]),
        ),
        (
            "ifRevisionIs",
            {
                let mut update = BucketUpdate::default();
                update.if_revision_is = Some(4);
                update
            },
            json!(4),
        ),
    ]
}

#[tokio::test]
async fn bucket_crud_r5_single_field_update_table() {
    for (key, update, expected) in single_field_updates() {
        let (b, m) = setup(MASTER, &[(200, CREATE)]).await;
        b.update(&id(), update).await.unwrap();
        let (endpoint, body) = calls(&m).remove(0);
        assert_eq!(endpoint, "b2_update_bucket");
        assert_eq!(
            body,
            json!({"accountId": "0123456789ab", "bucketId": "4a48fe8875c6214145260818", key: expected}),
            "single-field update for {key}"
        );
    }
}

#[tokio::test]
async fn bucket_crud_r6_none_omits_some_empty_clears() {
    let (b, m) = setup(MASTER, &[(200, CREATE), (200, CREATE)]).await;
    b.update(&id(), BucketUpdate::default()).await.unwrap();
    let keep = calls(&m)[0].1.clone();
    for k in ["bucketInfo", "corsRules", "lifecycleRules"] {
        assert!(keep.get(k).is_none(), "None must omit {k}");
    }
    let clear = {
        let mut update = BucketUpdate::default();
        update.bucket_info = Some(BTreeMap::new());
        update.cors_rules = Some(vec![]);
        update.lifecycle_rules = Some(vec![]);
        update
    };
    b.update(&id(), clear).await.unwrap();
    let body = calls(&m)[1].1.clone();
    assert_eq!(body["bucketInfo"], json!({}));
    assert_eq!(body["corsRules"], json!([]));
    assert_eq!(body["lifecycleRules"], json!([]));
}

#[tokio::test]
async fn bucket_crud_r7_conflict_409_not_retried() {
    let (b, m) = setup(MASTER, &[(409, CONFLICT)]).await;
    let update = {
        let mut update = BucketUpdate::default();
        update.if_revision_is = Some(1);
        update
    };
    let err = b.update(&id(), update).await.unwrap_err();
    assert!(err.is_conflict());
    assert_eq!(err.status(), Some(409));
    assert_eq!(count(&m, "b2_update_bucket"), 1);
}

#[tokio::test]
async fn bucket_crud_r8_delete_preserves_b2_code() {
    let (b, m) = setup(MASTER, &[(400, NON_EMPTY), (200, CREATE)]).await;
    let err = b.delete(&id()).await.unwrap_err();
    assert_eq!(err.b2_code(), Some("cannot_delete_non_empty_bucket"));
    assert_eq!(
        calls(&m)[0].1,
        json!({"accountId": "0123456789ab", "bucketId": "4a48fe8875c6214145260818"})
    );
    assert_eq!(b.delete(&id()).await.unwrap().bucket_name, "example-bucket");
}

#[tokio::test]
async fn bucket_crud_r9_one_authorize_on_expired_token() {
    let (b, m) = setup(MASTER, &[(401, EXPIRED), (200, LIST_ONE)]).await;
    assert_eq!(m.0.authorizes.load(Ordering::SeqCst), 1);
    let out = b.list(&BucketFilter::default()).await.unwrap();
    assert_eq!(out.len(), 1);
    // One at construction plus exactly one refresh.
    assert_eq!(m.0.authorizes.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn bucket_crud_r10_restricted_key_lists_per_allowed_bucket() {
    let (b, m) = setup(MULTI, &[(200, LIST_ONE), (200, LIST_SNAPSHOT)]).await;
    let out = b.list(&BucketFilter::default()).await.unwrap();
    assert_eq!(out.len(), 2, "results merged");
    let ids: Vec<Value> = calls(&m)
        .into_iter()
        .map(|(_, v)| v["bucketId"].clone())
        .collect();
    assert_eq!(
        ids,
        [
            json!("4a48fe8875c6214145260818"),
            json!("5b59ff9986d7325256371929")
        ]
    );

    let (b, m) = setup(SINGLE, &[(200, LIST_ONE)]).await;
    b.list(&BucketFilter::default()).await.unwrap();
    assert_eq!(calls(&m).len(), 1);
    assert_eq!(calls(&m)[0].1["bucketId"], "4a48fe8875c6214145260818");
}

#[tokio::test]
async fn bucket_crud_r10_restricted_key_keeps_an_explicit_filter() {
    let (b, m) = setup(MULTI, &[(200, EMPTY_LIST), (200, EMPTY_LIST)]).await;
    let filter = BucketFilter {
        bucket_name: Some("example-bucket-a".into()),
        ..Default::default()
    };
    b.list(&filter).await.unwrap();
    let requests = calls(&m);
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].1,
        json!({"accountId": "0123456789ab", "bucketName": "example-bucket-a"})
    );
}

#[tokio::test]
async fn bucket_crud_r10_master_key_sends_one_unfiltered_request() {
    let (b, m) = setup(MASTER, &[(200, LIST_ONE)]).await;
    b.list(&BucketFilter::default()).await.unwrap();
    assert_eq!(calls(&m).len(), 1);
    assert!(calls(&m)[0].1.get("bucketId").is_none());
}
