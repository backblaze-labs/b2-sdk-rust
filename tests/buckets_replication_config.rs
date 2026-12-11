#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
#![allow(clippy::field_reassign_with_default)]

use b2_sdk::buckets::replication::{
    ReplicationConfiguration, ReplicationDestination, ReplicationRule, ReplicationSource,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[test]
fn bucket_replication_config_r1_serde_roundtrip_sides_and_envelope() {
    let rule = ReplicationRule::new("rule", "destination");
    let source = ReplicationSource::new("source-key", vec![rule]);
    let destination = ReplicationDestination::new(BTreeMap::from([(
        "source-key".into(),
        "destination-key".into(),
    )]));
    let config = ReplicationConfiguration::new(Some(source), Some(destination));
    let expected = json!({"asReplicationSource":{"replicationRules":[{"replicationRuleName":"rule","destinationBucketId":"destination","fileNamePrefix":"","includeExistingFiles":false,"isEnabled":true,"priority":128}],"sourceApplicationKeyId":"source-key"},"asReplicationDestination":{"sourceToDestinationKeyMapping":{"source-key":"destination-key"}}});
    assert_eq!(serde_json::to_value(&config).unwrap(), expected);
    let roundtrip: ReplicationConfiguration = serde_json::from_value(expected.clone()).unwrap();
    assert_eq!(serde_json::to_value(roundtrip).unwrap(), expected);
    for raw in [
        json!({"asReplicationSource":null,"asReplicationDestination":null}),
        json!({"asReplicationSource":null}),
        json!({"asReplicationDestination":null}),
    ] {
        let parsed: ReplicationConfiguration = serde_json::from_value(raw).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), json!({}));
    }
    let envelope: b2_sdk::types::bucket::ReadAuthorized =
        serde_json::from_value(json!({"isClientAuthorizedToRead":true,"value":expected})).unwrap();
    assert!(envelope.is_client_authorized_to_read);
    let value: Value = envelope.value.unwrap();
    assert_eq!(
        value["asReplicationSource"]["replicationRules"][0]["priority"],
        128
    );
}

use b2_sdk::buckets::{BucketCreate, BucketUpdate};
use b2_sdk::transport::{BoxFuture, HttpTransport, Simulator, TransportError};
use b2_sdk::{Client, ClientOptions, ErrorKind};
use bytes::Bytes;
use http::{Request, Response};
use std::sync::{Arc, Mutex};

#[derive(Debug)]
struct Capture {
    simulator: Simulator,
    calls: Mutex<Vec<(String, Value)>>,
    list_override: Mutex<Option<Value>>,
    fail_list: Mutex<bool>,
    fail_list_status: Mutex<u16>,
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
        if path.ends_with("b2_list_buckets") && *self.fail_list.lock().unwrap() {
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
        if path.ends_with("b2_list_buckets")
            && let Some(mut bucket) = self.list_override.lock().unwrap().clone()
        {
            let body: Value = serde_json::from_slice(request.body()).unwrap();
            bucket["bucketId"] = body["bucketId"].clone();
            return Box::pin(async move {
                Ok(Response::builder()
                    .status(200)
                    .body(Bytes::from(json!({"buckets":[bucket]}).to_string()))
                    .unwrap())
            });
        }
        self.simulator.execute(request)
    }
}
async fn setup() -> (Client, Arc<Capture>) {
    let transport = Arc::new(Capture {
        simulator: Simulator::new(),
        calls: Mutex::new(Vec::new()),
        list_override: Mutex::new(None),
        fail_list: Mutex::new(false),
        fail_list_status: Mutex::new(403),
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
async fn bucket_replication_config_r4_empty_config_invalid_no_calls() {
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("replication-validation");
    let invalid = json!({});
    let create = BucketCreate {
        replication_configuration: Some(invalid.clone()),
        ..Default::default()
    };
    assert_eq!(
        client
            .buckets()
            .create("replication-validation", create)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidConfig
    );
    let update = {
        let mut update = BucketUpdate::default();
        update.replication_configuration = Some(invalid);
        update
    };
    assert_eq!(
        client
            .buckets()
            .update(&id, update)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidConfig
    );
    assert!(capture.calls.lock().unwrap().is_empty());
}
#[tokio::test]
async fn bucket_replication_config_r5_rule_validation_table() {
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("replication-invalid");
    let rule = json!({"replicationRuleName":"name","destinationBucketId":"bucket","fileNamePrefix":"","includeExistingFiles":false,"isEnabled":true,"priority":128});
    let mut missing_name = rule.clone();
    missing_name["replicationRuleName"] = json!("");
    let mut missing_destination = rule.clone();
    missing_destination["destinationBucketId"] = json!("");
    for rules in [
        vec![missing_name],
        vec![missing_destination],
        vec![rule.clone(), rule.clone(), rule],
    ] {
        let config = json!({"asReplicationSource":{"sourceApplicationKeyId":"source","replicationRules":rules}});
        let create = BucketCreate {
            replication_configuration: Some(config.clone()),
            ..Default::default()
        };
        assert_eq!(
            client
                .buckets()
                .create("invalid-replication", create)
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidConfig
        );
        let update = {
            let mut update = BucketUpdate::default();
            update.replication_configuration = Some(config);
            update
        };
        assert_eq!(
            client
                .buckets()
                .update(&id, update)
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidConfig
        );
    }
    assert!(capture.calls.lock().unwrap().is_empty());
}

fn source() -> ReplicationSource {
    ReplicationSource::new(
        "source-key",
        vec![ReplicationRule::new("rule", "destination")],
    )
}
fn destination() -> ReplicationDestination {
    ReplicationDestination::new(BTreeMap::from([(
        "source-key".into(),
        "destination-key".into(),
    )]))
}
#[tokio::test]
async fn bucket_replication_config_r2_create_sends_config() {
    let (client, capture) = setup().await;
    let config = ReplicationConfiguration::new(Some(source()), Some(destination()));
    let attrs = BucketCreate::default()
        .with_replication_configuration(config.clone())
        .unwrap();
    client
        .buckets()
        .create("replication-create", attrs)
        .await
        .unwrap();
    let calls = capture.calls.lock().unwrap();
    let body = &calls
        .iter()
        .find(|(p, _)| p.ends_with("b2_create_bucket"))
        .unwrap()
        .1;
    assert_eq!(
        body["replicationConfiguration"],
        serde_json::to_value(config).unwrap()
    );
}
#[tokio::test]
async fn replication_source_key_alone_is_not_an_empty_configuration() {
    let (client, capture) = setup().await;
    let config =
        ReplicationConfiguration::new(Some(ReplicationSource::new("source-key", Vec::new())), None);
    let attrs = BucketCreate::default()
        .with_replication_configuration(config.clone())
        .unwrap();
    client
        .buckets()
        .create("replication-key-only", attrs)
        .await
        .unwrap();
    let calls = capture.calls.lock().unwrap();
    let (_, body) = calls
        .iter()
        .find(|(path, _)| path.ends_with("b2_create_bucket"))
        .unwrap();
    assert_eq!(
        body["replicationConfiguration"],
        serde_json::to_value(config).unwrap()
    );
}

#[tokio::test]
async fn bucket_replication_config_r3_none_omits_key() {
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("replication-keep");
    client
        .buckets()
        .update(&id, BucketUpdate::default())
        .await
        .unwrap();
    let calls = capture.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].1.get("replicationConfiguration").is_none());
}

fn readable_bucket(envelope: Option<Value>) -> Value {
    let mut fixture: Value =
        serde_json::from_str(include_str!("fixtures/v4/list_buckets_full_settings.json")).unwrap();
    let mut bucket = fixture["buckets"][0].take();
    if let Some(envelope) = envelope {
        bucket["replicationConfiguration"] = envelope;
    } else {
        bucket
            .as_object_mut()
            .unwrap()
            .remove("replicationConfiguration");
    }
    bucket
}
#[tokio::test]
async fn bucket_replication_config_r6_partial_update_preserves_other_side() {
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("replication-merge");
    let preserved = json!({"sourceToDestinationKeyMapping":{"old-source":"old-destination"},"future":"preserve"});
    *capture.list_override.lock().unwrap() = Some(readable_bucket(Some(
        json!({"isClientAuthorizedToRead":true,"value":{"asReplicationDestination":preserved}}),
    )));
    let config = ReplicationConfiguration::new(Some(source()), None);
    client
        .buckets()
        .update(
            &id,
            BucketUpdate::default()
                .with_replication_configuration(config)
                .unwrap(),
        )
        .await
        .unwrap_err();
    let calls = capture.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(calls[0].0.ends_with("b2_list_buckets"));
    assert_eq!(calls[0].1["bucketId"], id.as_str());
    assert!(calls[1].0.ends_with("b2_update_bucket"));
    assert_eq!(
        calls[1].1["replicationConfiguration"]["asReplicationDestination"],
        preserved
    );
    assert_eq!(calls[1].1["ifRevisionIs"], 7);
}

#[tokio::test]
async fn bucket_replication_config_r7_hidden_config_blocks_partial_update() {
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("replication-hidden");
    *capture.list_override.lock().unwrap() = Some(readable_bucket(Some(
        json!({"isClientAuthorizedToRead":false,"value":null}),
    )));
    let config = ReplicationConfiguration::new(Some(source()), None);
    let error = client
        .buckets()
        .update(
            &id,
            BucketUpdate::default()
                .with_replication_configuration(config)
                .unwrap(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ReplicationUnreadable);
    let calls = capture.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].0.ends_with("b2_list_buckets"));
}
#[tokio::test]
async fn bucket_replication_config_r7_none_update_proceeds_when_hidden() {
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("replication-hidden-noop");
    *capture.list_override.lock().unwrap() = Some(readable_bucket(Some(
        json!({"isClientAuthorizedToRead":false,"value":null}),
    )));
    client
        .buckets()
        .update(&id, BucketUpdate::default())
        .await
        .unwrap();
    let calls = capture.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].0.ends_with("b2_update_bucket"));
}
#[tokio::test]
async fn bucket_replication_config_r6_partial_update_on_unset_config_sends_supplied_side() {
    for envelope in [
        None,
        Some(json!({"isClientAuthorizedToRead":true,"value":null})),
    ] {
        let (client, capture) = setup().await;
        let id = capture.simulator.seed("replication-unset");
        let mut bucket = readable_bucket(envelope);
        bucket["revision"] = json!(1);
        *capture.list_override.lock().unwrap() = Some(bucket);
        let config = ReplicationConfiguration::new(Some(source()), None);
        client
            .buckets()
            .update(
                &id,
                BucketUpdate::default()
                    .with_replication_configuration(config)
                    .unwrap(),
            )
            .await
            .unwrap();
        let calls = capture.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls[1].0.ends_with("b2_update_bucket"));
        assert_eq!(
            calls[1].1["replicationConfiguration"]["asReplicationSource"]["sourceApplicationKeyId"],
            "source-key"
        );
        assert_eq!(calls[1].1["ifRevisionIs"], 1);
    }
}
#[test]
fn bucket_replication_config_r8_parses_disabled_missing_priority_hidden_null_sides() {
    use b2_sdk::buckets::replication::ReplicationRead;
    let mut bucket: b2_sdk::buckets::Bucket =
        serde_json::from_value(readable_bucket(None)).unwrap();
    assert!(matches!(
        bucket.typed_replication_configuration().unwrap(),
        ReplicationRead::Absent
    ));
    bucket = serde_json::from_value(readable_bucket(Some(
        json!({"isClientAuthorizedToRead":false,"value":null}),
    )))
    .unwrap();
    assert!(matches!(
        bucket.typed_replication_configuration().unwrap(),
        ReplicationRead::Hidden
    ));
    bucket = serde_json::from_value(readable_bucket(Some(
        json!({"isClientAuthorizedToRead":true,"value":null}),
    )))
    .unwrap();
    assert!(matches!(
        bucket.typed_replication_configuration().unwrap(),
        ReplicationRead::Absent
    ));
    bucket = serde_json::from_value(readable_bucket(Some(json!({"isClientAuthorizedToRead":true,"value":{"asReplicationSource":{"sourceApplicationKeyId":"key","replicationRules":[{"replicationRuleName":"disabled","destinationBucketId":"dest","isEnabled":false}]},"asReplicationDestination":null}})))).unwrap();
    let ReplicationRead::Visible(config) = bucket.typed_replication_configuration().unwrap() else {
        panic!("expected visible settings")
    };
    let rule = &config.as_replication_source.unwrap().replication_rules[0];
    assert!(!rule.is_enabled);
    assert_eq!(rule.priority, 0);
    assert!(config.as_replication_destination.is_none());
}

#[tokio::test]
async fn replication_simulator_stores_and_preserves_configuration() {
    use b2_sdk::buckets::replication::ReplicationRead;
    let (client, _capture) = setup().await;
    let config = ReplicationConfiguration::new(Some(source()), Some(destination()));
    let bucket = client
        .buckets()
        .create(
            "replication-simulator",
            BucketCreate::default()
                .with_replication_configuration(config.clone())
                .unwrap(),
        )
        .await
        .unwrap()
        .bucket;
    assert_eq!(
        bucket.typed_replication_configuration().unwrap(),
        ReplicationRead::Visible(config.clone())
    );
    let retrieved = client.buckets().get("replication-simulator").await.unwrap();
    assert_eq!(
        retrieved.typed_replication_configuration().unwrap(),
        ReplicationRead::Visible(config)
    );
    let updated = client
        .buckets()
        .update(
            &bucket.bucket_id,
            BucketUpdate::default()
                .with_replication_configuration(ReplicationConfiguration::new(
                    None,
                    Some(destination()),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let ReplicationRead::Visible(merged) = updated.typed_replication_configuration().unwrap()
    else {
        panic!("settings must be visible")
    };
    assert_eq!(merged.as_replication_source, Some(source()));
    assert_eq!(merged.as_replication_destination, Some(destination()));
}

#[tokio::test]
async fn replication_failed_read_never_sends_update() {
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("replication-read-fail");
    *capture.fail_list.lock().unwrap() = true;
    let error = client
        .buckets()
        .update(
            &id,
            BucketUpdate::default()
                .with_replication_configuration(ReplicationConfiguration::new(
                    None,
                    Some(destination()),
                ))
                .unwrap(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ReplicationUnreadable);
    let calls = capture.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].0.ends_with("b2_list_buckets"));
}
#[tokio::test]
async fn replication_partial_update_honors_explicit_revision() {
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("replication-revision");
    *capture.list_override.lock().unwrap() = Some(readable_bucket(None));
    let mut update = BucketUpdate::default()
        .with_replication_configuration(ReplicationConfiguration::new(None, Some(destination())))
        .unwrap();
    update.if_revision_is = Some(1);
    client.buckets().update(&id, update).await.unwrap();
    let calls = capture.calls.lock().unwrap();
    assert_eq!(calls[1].1["ifRevisionIs"], 1);
}
#[tokio::test]
async fn replication_full_update_does_not_read_and_no_config_update_does_not_clear() {
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("replication-full");
    *capture.fail_list.lock().unwrap() = true;
    let config = ReplicationConfiguration::new(Some(source()), Some(destination()));
    client
        .buckets()
        .update(
            &id,
            BucketUpdate::default()
                .with_replication_configuration(config.clone())
                .unwrap(),
        )
        .await
        .unwrap();
    let updated = client
        .buckets()
        .update(&id, BucketUpdate::default())
        .await
        .unwrap();
    assert_eq!(
        updated.typed_replication_configuration().unwrap(),
        b2_sdk::buckets::replication::ReplicationRead::Visible(config)
    );
    let calls = capture.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|(p, _)| p.ends_with("b2_update_bucket")));
}

#[tokio::test]
async fn replication_empty_destination_mapping_does_not_clear() {
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("replication-empty-mapping");
    let config =
        ReplicationConfiguration::new(None, Some(ReplicationDestination::new(BTreeMap::new())));
    let error = client
        .buckets()
        .update(
            &id,
            BucketUpdate::default()
                .with_replication_configuration(config)
                .unwrap(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidConfig);
    assert!(capture.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn replication_accepts_two_rules_at_upper_boundary() {
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("replication-two-rules");
    let config = ReplicationConfiguration::new(
        Some(ReplicationSource::new(
            "key",
            vec![
                ReplicationRule::new("a", "dest"),
                ReplicationRule::new("b", "dest"),
            ],
        )),
        Some(destination()),
    );
    client
        .buckets()
        .update(
            &id,
            BucketUpdate::default()
                .with_replication_configuration(config)
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(capture.calls.lock().unwrap()[0].1["replicationConfiguration"]["asReplicationSource"]["replicationRules"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn replication_read_failure_preserves_service_error_as_source() {
    use std::error::Error as _;
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("replication-read-source");
    *capture.fail_list.lock().unwrap() = true;
    let options = BucketUpdate::default()
        .with_replication_configuration(ReplicationConfiguration::new(None, Some(destination())))
        .unwrap();
    let error = client.buckets().update(&id, options).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ReplicationUnreadable);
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

#[tokio::test(start_paused = true)]
async fn replication_read_failure_preserves_transient_retry_classification() {
    use std::error::Error as _;
    let (client, capture) = setup().await;
    let id = capture.simulator.seed("replication-transient-read");
    *capture.fail_list.lock().unwrap() = true;
    *capture.fail_list_status.lock().unwrap() = 503;
    let options = BucketUpdate::default()
        .with_replication_configuration(ReplicationConfiguration::new(None, Some(destination())))
        .unwrap();
    let error = client.buckets().update(&id, options).await.unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ReplicationUnreadable);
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
