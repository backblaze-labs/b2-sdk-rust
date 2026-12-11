#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
//! Lifecycle rule contracts through public bucket operations.
#![allow(clippy::field_reassign_with_default)]

use b2_sdk::buckets::lifecycle::{LifecycleRule, LifecycleRules};
use b2_sdk::buckets::{BucketCreate, BucketUpdate};
use b2_sdk::transport::{BoxFuture, HttpTransport, Simulator, TransportError};
use b2_sdk::{Client, ClientOptions, ErrorKind};
use bytes::Bytes;
use http::{Request, Response};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[derive(Debug)]
struct Capture {
    simulator: Simulator,
    calls: Mutex<Vec<(String, Value)>>,
    reject_update: Mutex<bool>,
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
        if path.ends_with("b2_update_bucket") && *self.reject_update.lock().unwrap() {
            return Box::pin(async {
                Ok(Response::builder()
                    .status(400)
                    .body(Bytes::from_static(
                        br#"{"code":"bad_request","message":"bad lifecycle rule"}"#,
                    ))
                    .unwrap())
            });
        }
        self.simulator.execute(request)
    }
}
async fn setup() -> (Client, Arc<Capture>) {
    let mock = Arc::new(Capture {
        simulator: Simulator::new(),
        calls: Mutex::new(Vec::new()),
        reject_update: Mutex::new(false),
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(mock.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    (client, mock)
}
fn rule() -> LifecycleRule {
    LifecycleRule::new("logs/")
        .with_days_from_uploading_to_hiding(Some(30))
        .with_days_from_hiding_to_deleting(Some(1))
}
#[test]
fn bucket_lifecycle_r1_serde_roundtrip_v4_fixture() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/v4/list_buckets_full_settings.json")).unwrap();
    let raw = fixture["buckets"][0]["lifecycleRules"][0].clone();
    let parsed: LifecycleRule = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), raw);
    let empty_prefix = LifecycleRule::new("").with_days_from_hiding_to_deleting(Some(1));
    assert_eq!(
        serde_json::to_value(empty_prefix).unwrap(),
        json!({"fileNamePrefix":"","daysFromHidingToDeleting":1})
    );
    let mixed = json!({"fileNamePrefix":"logs/","daysFromUploadingToHiding":null,"daysFromHidingToDeleting":7});
    let parsed: LifecycleRule = serde_json::from_value(mixed).unwrap();
    assert_eq!(
        serde_json::to_value(parsed).unwrap(),
        json!({"fileNamePrefix":"logs/","daysFromHidingToDeleting":7})
    );
}
#[tokio::test]
async fn bucket_lifecycle_r2_create_sends_rules() {
    let (client, mock) = setup().await;
    let attrs = BucketCreate::default()
        .with_lifecycle_rules(vec![rule()])
        .unwrap();
    let bucket = client
        .buckets()
        .create("lifecycle-create", attrs)
        .await
        .unwrap()
        .bucket;
    assert_eq!(bucket.typed_lifecycle_rules().unwrap().rules(), &[rule()]);
    let calls = mock.calls.lock().unwrap();
    let body = &calls
        .iter()
        .find(|(path, _)| path.ends_with("b2_create_bucket"))
        .unwrap()
        .1;
    assert_eq!(
        body["lifecycleRules"],
        json!([{"fileNamePrefix":"logs/","daysFromUploadingToHiding":30,"daysFromHidingToDeleting":1}])
    );
}
#[tokio::test]
async fn bucket_lifecycle_r3_none_keeps_and_r4_empty_clears() {
    let (client, mock) = setup().await;
    let bucket = client
        .buckets()
        .create(
            "lifecycle-keep",
            BucketCreate::default()
                .with_lifecycle_rules(vec![rule()])
                .unwrap(),
        )
        .await
        .unwrap()
        .bucket;
    let kept = client
        .buckets()
        .update(&bucket.bucket_id, BucketUpdate::default())
        .await
        .unwrap();
    assert_eq!(kept.typed_lifecycle_rules().unwrap().rules(), &[rule()]);
    assert!(
        mock.calls
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .1
            .get("lifecycleRules")
            .is_none()
    );
    let cleared = client
        .buckets()
        .update(
            &bucket.bucket_id,
            BucketUpdate::default()
                .with_lifecycle_rules(Vec::<LifecycleRule>::new())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(cleared.lifecycle_rules.is_empty());
    assert_eq!(
        mock.calls.lock().unwrap().last().unwrap().1["lifecycleRules"],
        json!([])
    );
}
#[tokio::test]
async fn bucket_lifecycle_r5_invalid_rules_rejected_no_calls() {
    let (client, mock) = setup().await;
    let id = mock.simulator.seed("existing-lifecycle");
    for raw in [
        json!({"fileNamePrefix":""}),
        json!({"fileNamePrefix":"x","daysFromUploadingToHiding":0}),
        json!({"fileNamePrefix":"x","daysFromHidingToDeleting":0}),
        json!({"fileNamePrefix":"x","daysFromStartingToCancelingUnfinishedLargeFiles":0}),
    ] {
        let attrs = BucketCreate {
            lifecycle_rules: Some(vec![raw.clone()]),
            ..Default::default()
        };
        assert_eq!(
            client
                .buckets()
                .create("existing-lifecycle", attrs)
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidConfig
        );
        let attrs = {
            let mut update = BucketUpdate::default();
            update.lifecycle_rules = Some(vec![raw]);
            update
        };
        assert_eq!(
            client
                .buckets()
                .update(&id, attrs)
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidConfig
        );
    }
    assert!(mock.calls.lock().unwrap().is_empty());
}
#[test]
fn bucket_lifecycle_r6_null_and_missing_days_are_none() {
    let rule: LifecycleRule = serde_json::from_value(
        json!({"fileNamePrefix":"","daysFromUploadingToHiding":null,"daysFromHidingToDeleting":9}),
    )
    .unwrap();
    assert_eq!(rule.days_from_uploading_to_hiding(), None);
    assert_eq!(rule.days_from_hiding_to_deleting(), Some(9));
    assert_eq!(rule.days_from_starting_to_canceling(), None);
}
#[tokio::test]
async fn bucket_lifecycle_r7_duplicate_prefixes_keep_order() {
    let (client, mock) = setup().await;
    let id = mock.simulator.seed("lifecycle-order");
    let first = LifecycleRule::new("same/").with_days_from_hiding_to_deleting(Some(1));
    let second = LifecycleRule::new("same/").with_days_from_hiding_to_deleting(Some(2));
    client
        .buckets()
        .update(
            &id,
            BucketUpdate::default()
                .with_lifecycle_rules(vec![first, second])
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        mock.calls.lock().unwrap().last().unwrap().1["lifecycleRules"],
        json!([{"fileNamePrefix":"same/","daysFromHidingToDeleting":1},{"fileNamePrefix":"same/","daysFromHidingToDeleting":2}])
    );
}
#[tokio::test]
async fn bucket_lifecycle_r8_service_error_unchanged() {
    let (client, mock) = setup().await;
    let id = mock.simulator.seed("lifecycle-error");
    *mock.reject_update.lock().unwrap() = true;
    let error = client
        .buckets()
        .update(
            &id,
            BucketUpdate::default()
                .with_lifecycle_rules(vec![rule()])
                .unwrap(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Api);
    assert_eq!(error.b2_code(), Some("bad_request"));
    assert!(error.to_string().contains("bad lifecycle rule"));
}
#[tokio::test]
async fn bucket_lifecycle_r9_unchanged_preserves_and_changed_drops_unknown_members() {
    let (client, mock) = setup().await;
    let raw = json!({"fileNamePrefix":"logs/","daysFromHidingToDeleting":1,"futurePolicy":"keep"});
    let attrs = BucketCreate {
        lifecycle_rules: Some(vec![raw.clone()]),
        ..Default::default()
    };
    let bucket = client
        .buckets()
        .create("lifecycle-unknown", attrs)
        .await
        .unwrap()
        .bucket;
    let parsed: LifecycleRules = bucket.typed_lifecycle_rules().unwrap();
    client
        .buckets()
        .update(
            &bucket.bucket_id,
            BucketUpdate::default()
                .with_lifecycle_rules(parsed.clone())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        mock.calls.lock().unwrap().last().unwrap().1["lifecycleRules"],
        json!([raw])
    );
    let mut changed = parsed;
    changed.rules_mut()[0] = changed.rules()[0]
        .clone()
        .with_days_from_hiding_to_deleting(Some(7));
    client
        .buckets()
        .update(
            &bucket.bucket_id,
            BucketUpdate::default()
                .with_lifecycle_rules(changed)
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        mock.calls.lock().unwrap().last().unwrap().1["lifecycleRules"],
        json!([{"fileNamePrefix":"logs/","daysFromHidingToDeleting":7}])
    );
}

#[tokio::test]
async fn bucket_lifecycle_changed_list_drops_unknown_members_from_all_rules() {
    let (client, mock) = setup().await;
    let raw = json!({"fileNamePrefix":"logs/","daysFromHidingToDeleting":1,"futurePolicy":"keep"});
    let bucket = client
        .buckets()
        .create(
            "lifecycle-add",
            BucketCreate {
                lifecycle_rules: Some(vec![raw]),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .bucket;
    let mut rules = bucket.typed_lifecycle_rules().unwrap();
    rules
        .rules_mut()
        .push(LifecycleRule::new("other/").with_days_from_hiding_to_deleting(Some(2)));
    client
        .buckets()
        .update(
            &bucket.bucket_id,
            BucketUpdate::default().with_lifecycle_rules(rules).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        mock.calls.lock().unwrap().last().unwrap().1["lifecycleRules"],
        json!([{"fileNamePrefix":"logs/","daysFromHidingToDeleting":1},{"fileNamePrefix":"other/","daysFromHidingToDeleting":2}])
    );
}

#[tokio::test]
async fn bucket_lifecycle_rule_count_limit_is_enforced_by_service() {
    let (client, mock) = setup().await;
    let id = mock.simulator.seed("lifecycle-count");
    *mock.reject_update.lock().unwrap() = true;
    let rules: Vec<_> = (0..101)
        .map(|index| {
            LifecycleRule::new(format!("p{index}/")).with_days_from_hiding_to_deleting(Some(1))
        })
        .collect();
    let error = client
        .buckets()
        .update(
            &id,
            BucketUpdate::default().with_lifecycle_rules(rules).unwrap(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Api);
    assert_eq!(error.status(), Some(400));
    assert_eq!(
        mock.calls.lock().unwrap()[0].1["lifecycleRules"]
            .as_array()
            .unwrap()
            .len(),
        101
    );
}
