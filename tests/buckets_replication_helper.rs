#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
//! Replication setup contracts through the public API and simulator.
#![allow(clippy::field_reassign_with_default)]

use b2_sdk::buckets::replication_helper::{ReplicationOptions, setup_replication};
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
    fail_update: Mutex<Option<String>>,
    concurrent_update: Mutex<Option<String>>,
    hidden: Mutex<Option<String>>,
    fail_read: Mutex<Option<String>>,
    non_object: Mutex<Option<(String, Value)>>,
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
        if path.ends_with("b2_update_bucket") {
            let body: Value = serde_json::from_slice(request.body()).unwrap();
            let id = body["bucketId"].as_str().unwrap();
            let fail = {
                let mut slot = self.fail_update.lock().unwrap();
                if slot.as_deref() == Some(id) {
                    slot.take();
                    true
                } else {
                    false
                }
            };
            if fail {
                return Box::pin(async {
                    Ok(Response::builder()
                        .status(403)
                        .header("x-bz-request-id", "synthetic-request-id")
                        .body(Bytes::from_static(
                            br#"{"code":"access_denied","message":"denied"}"#,
                        ))
                        .unwrap())
                });
            }
        }
        if path.ends_with("b2_list_buckets") {
            let body: Value = serde_json::from_slice(request.body()).unwrap();
            let id = body["bucketId"].as_str().unwrap_or("");
            if self.fail_read.lock().unwrap().as_deref() == Some(id) {
                return Box::pin(async {
                    Ok(Response::builder()
                        .status(403)
                        .body(Bytes::from_static(
                            br#"{"code":"access_denied","message":"denied"}"#,
                        ))
                        .unwrap())
                });
            }
            if self.hidden.lock().unwrap().as_deref() == Some(id) {
                return Box::pin(async move {
                    let response = self.simulator.execute(request).await?;
                    let mut value: Value = serde_json::from_slice(response.body()).unwrap();
                    value["buckets"][0]["replicationConfiguration"] =
                        json!({"isClientAuthorizedToRead":false,"value":null});
                    Ok(Response::builder()
                        .status(200)
                        .body(Bytes::from(value.to_string()))
                        .unwrap())
                });
            }
            let override_side = self.non_object.lock().unwrap().clone();
            if let Some((target, config)) = override_side.filter(|(target, _)| target == id) {
                let _ = target;
                return Box::pin(async move {
                    let response = self.simulator.execute(request).await?;
                    let mut value: Value = serde_json::from_slice(response.body()).unwrap();
                    value["buckets"][0]["replicationConfiguration"] =
                        json!({"isClientAuthorizedToRead": true, "value": config});
                    Ok(Response::builder()
                        .status(200)
                        .body(Bytes::from(value.to_string()))
                        .unwrap())
                });
            }
            let reads = self
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|(path, value)| {
                    path.ends_with("b2_list_buckets") && value["bucketId"] == id
                })
                .count();
            let concurrent = {
                let mut slot = self.concurrent_update.lock().unwrap();
                if reads == 2 && slot.as_deref() == Some(id) {
                    slot.take();
                    true
                } else {
                    false
                }
            };
            if concurrent {
                let uri = request
                    .uri()
                    .to_string()
                    .replace("b2_list_buckets", "b2_update_bucket");
                let mut injected = Request::builder().method(request.method()).uri(uri).body(Bytes::from(json!({"accountId":body["accountId"],"bucketId":body["bucketId"],"bucketInfo":{"concurrent":"kept"}}).to_string())).unwrap();
                *injected.headers_mut() = request.headers().clone();
                return Box::pin(async move {
                    let result = self.simulator.execute(injected).await?;
                    assert!(result.status().is_success());
                    self.simulator.execute(request).await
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
        fail_update: Mutex::new(None),
        concurrent_update: Mutex::new(None),
        hidden: Mutex::new(None),
        fail_read: Mutex::new(None),
        non_object: Mutex::new(None),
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
async fn bucket_replication_helper_r1_reads_precede_updates() {
    let (client, capture) = setup().await;
    let source = capture.simulator.seed("helper-source");
    let dest = capture.simulator.seed("helper-destination");
    let result = setup_replication(
        &client.buckets(),
        &source,
        &client.buckets(),
        &dest,
        "source-key",
        "destination-key",
        ReplicationOptions::default(),
    )
    .await
    .unwrap();
    let calls = capture.calls.lock().unwrap();
    assert!(calls[0].0.ends_with("b2_list_buckets"));
    assert!(calls[1].0.ends_with("b2_list_buckets"));
    assert_eq!(calls[0].1["bucketId"], source.as_str());
    assert_eq!(calls[1].1["bucketId"], dest.as_str());
    let updates: Vec<_> = calls
        .iter()
        .filter(|(path, _)| path.ends_with("b2_update_bucket"))
        .collect();
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0].1["bucketId"], dest.as_str());
    assert_eq!(updates[1].1["bucketId"], source.as_str());
    assert_eq!(
        result
            .source
            .as_replication_source
            .unwrap()
            .replication_rules[0]
            .replication_rule_name,
        format!("replicate-{}-da39a3ee", dest.as_str())
    );
    assert_eq!(
        result
            .destination
            .as_replication_destination
            .unwrap()
            .source_to_destination_key_mapping["source-key"],
        "destination-key"
    );
    assert!(!calls.iter().any(|(p, _)| p.contains("_key")));
}

use b2_sdk::buckets::BucketUpdate;
use serde_json::json;
#[tokio::test]
async fn bucket_replication_helper_r2_preserves_rules_and_idempotent() {
    let (client, capture) = setup().await;
    let source = capture.simulator.seed("helper-existing-source");
    let destination = capture.simulator.seed("helper-existing-destination");
    let existing_rule = json!({"replicationRuleName":"existing","destinationBucketId":"old-destination","fileNamePrefix":"old/","includeExistingFiles":false,"isEnabled":true,"priority":42,"futureRule":"preserve"});
    let source_config = json!({"asReplicationSource":{"sourceApplicationKeyId":"source-key","replicationRules":[existing_rule.clone()],"futureSource":"preserve"}});
    client
        .buckets()
        .update(&source, {
            let mut update = BucketUpdate::default();
            update.replication_configuration = Some(source_config);
            update
        })
        .await
        .unwrap();
    capture.calls.lock().unwrap().clear();
    let options = ReplicationOptions::default();
    setup_replication(
        &client.buckets(),
        &source,
        &client.buckets(),
        &destination,
        "source-key",
        "destination-key",
        options.clone(),
    )
    .await
    .unwrap();
    {
        let calls = capture.calls.lock().unwrap();
        let body = &calls
            .iter()
            .find(|(path, value)| {
                path.ends_with("b2_update_bucket") && value["bucketId"] == source.as_str()
            })
            .unwrap()
            .1;
        assert_eq!(
            body["replicationConfiguration"]["asReplicationSource"]["replicationRules"][0],
            existing_rule
        );
        assert_eq!(
            body["replicationConfiguration"]["asReplicationSource"]["futureSource"],
            "preserve"
        );
    }
    capture.calls.lock().unwrap().clear();
    setup_replication(
        &client.buckets(),
        &source,
        &client.buckets(),
        &destination,
        "source-key",
        "destination-key",
        options,
    )
    .await
    .unwrap();
    assert!(
        !capture
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(path, _)| path.ends_with("b2_update_bucket"))
    );
}

#[tokio::test]
async fn bucket_replication_helper_r3_preserves_mappings_and_conflicts() {
    let (client, capture) = setup().await;
    let source = capture.simulator.seed("helper-mapping-source");
    let destination = capture.simulator.seed("helper-mapping-destination");
    let mapping = json!({"asReplicationDestination":{"sourceToDestinationKeyMapping":{"other-source":"other-dest"},"futureDestination":"preserve"}});
    client
        .buckets()
        .update(&destination, {
            let mut update = BucketUpdate::default();
            update.replication_configuration = Some(mapping);
            update
        })
        .await
        .unwrap();
    capture.calls.lock().unwrap().clear();
    setup_replication(
        &client.buckets(),
        &source,
        &client.buckets(),
        &destination,
        "source-key",
        "destination-key",
        ReplicationOptions::default(),
    )
    .await
    .unwrap();
    {
        let calls = capture.calls.lock().unwrap();
        let body = &calls
            .iter()
            .find(|(path, value)| {
                path.ends_with("b2_update_bucket") && value["bucketId"] == destination.as_str()
            })
            .unwrap()
            .1;
        assert_eq!(
            body["replicationConfiguration"]["asReplicationDestination"]["sourceToDestinationKeyMapping"],
            json!({"other-source":"other-dest","source-key":"destination-key"})
        );
        assert_eq!(
            body["replicationConfiguration"]["asReplicationDestination"]["futureDestination"],
            "preserve"
        );
    }
    capture.calls.lock().unwrap().clear();
    let error = setup_replication(
        &client.buckets(),
        &source,
        &client.buckets(),
        &destination,
        "source-key",
        "different-dest",
        ReplicationOptions::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(
        !capture
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(path, _)| path.ends_with("b2_update_bucket"))
    );
    capture.calls.lock().unwrap().clear();
    let error = setup_replication(
        &client.buckets(),
        &source,
        &client.buckets(),
        &destination,
        "different-source",
        "destination-key",
        ReplicationOptions::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(
        !capture
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(path, _)| path.ends_with("b2_update_bucket"))
    );
}
#[tokio::test]
async fn bucket_replication_helper_r6_local_validation_table() {
    let (client, capture) = setup().await;
    let source = capture.simulator.seed("helper-invalid-source");
    let destination = capture.simulator.seed("helper-invalid-destination");
    for (src, dst, sk, dk, priority) in [
        (&source, &source, "key", "dest", None),
        (&source, &destination, "", "dest", None),
        (&source, &destination, "key", "", None),
        (&source, &destination, "key", "dest", Some(0)),
        (&source, &destination, "key", "dest", Some(2_147_483_648)),
    ] {
        let mut options = ReplicationOptions::default();
        options.priority = priority;
        let error = setup_replication(
            &client.buckets(),
            src,
            &client.buckets(),
            dst,
            sk,
            dk,
            options,
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    }
    assert!(capture.calls.lock().unwrap().is_empty());
}
#[tokio::test]
async fn bucket_replication_helper_r8_status_disabled_hidden_unauthorized() {
    use b2_sdk::buckets::replication_helper::replication_status;
    let (client, capture) = setup().await;
    let bucket = capture.simulator.seed("helper-status");
    assert!(
        replication_status(&client.buckets(), &bucket)
            .await
            .unwrap()
            .is_empty()
    );
    let config = json!({"asReplicationSource":{"sourceApplicationKeyId":"key","replicationRules":[{"replicationRuleName":"disabled","destinationBucketId":"other","isEnabled":false}]}});
    client
        .buckets()
        .update(&bucket, {
            let mut update = BucketUpdate::default();
            update.replication_configuration = Some(config);
            update
        })
        .await
        .unwrap();
    let rules = replication_status(&client.buckets(), &bucket)
        .await
        .unwrap();
    assert_eq!(rules.len(), 1);
    assert!(!rules[0].is_enabled);
}

#[tokio::test]
async fn bucket_replication_helper_r5_source_failure_partial_state_and_retry() {
    let (client, capture) = setup().await;
    let source = capture.simulator.seed("helper-failure-source");
    let destination = capture.simulator.seed("helper-failure-destination");
    *capture.fail_update.lock().unwrap() = Some(source.as_str().to_owned());
    let options = ReplicationOptions::default();
    let error = setup_replication(
        &client.buckets(),
        &source,
        &client.buckets(),
        &destination,
        "source-key",
        "dest-key",
        options.clone(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ReplicationPartial);
    let cause = std::error::Error::source(&error)
        .expect("source update error preserved")
        .downcast_ref::<b2_sdk::Error>()
        .unwrap();
    assert_eq!(
        (cause.status(), cause.b2_code(), cause.request_id()),
        (
            Some(403),
            Some("access_denied"),
            Some("synthetic-request-id")
        )
    );
    assert!(!cause.is_retryable());

    assert!(
        error
            .to_string()
            .contains("destination mapping was updated")
    );
    assert!(error.to_string().contains("retry with the same"));
    let updates: Vec<_> = capture
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(path, _)| path.ends_with("b2_update_bucket"))
        .map(|(_, value)| value["bucketId"].clone())
        .collect();
    assert_eq!(
        updates,
        vec![json!(destination.as_str()), json!(source.as_str())]
    );
    capture.calls.lock().unwrap().clear();
    setup_replication(
        &client.buckets(),
        &source,
        &client.buckets(),
        &destination,
        "source-key",
        "dest-key",
        options,
    )
    .await
    .unwrap();
    let updates: Vec<_> = capture
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(path, _)| path.ends_with("b2_update_bucket"))
        .map(|(_, value)| value["bucketId"].clone())
        .collect();
    assert_eq!(updates, vec![json!(source.as_str())]);
}
#[tokio::test]
async fn replication_helper_concurrent_changes_are_not_overwritten() {
    for at_source in [false, true] {
        let (client, capture) = setup().await;
        let source = capture.simulator.seed("helper-race-source");
        let destination = capture.simulator.seed("helper-race-destination");
        let target = if at_source { &source } else { &destination };
        *capture.concurrent_update.lock().unwrap() = Some(target.as_str().to_owned());
        let error = setup_replication(
            &client.buckets(),
            &source,
            &client.buckets(),
            &destination,
            "source-key",
            "dest-key",
            ReplicationOptions::default(),
        )
        .await
        .unwrap_err();
        if at_source {
            assert_eq!(error.kind(), b2_sdk::ErrorKind::ReplicationPartial);
        } else {
            assert!(error.is_conflict());
        }
        let buckets = client
            .buckets()
            .list(&b2_sdk::buckets::BucketFilter {
                bucket_id: Some(target.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(
            buckets[0].bucket_info.get("concurrent").map(String::as_str),
            Some("kept")
        );
    }
}

#[tokio::test]
async fn replication_helper_hidden_or_failed_read_never_updates() {
    use b2_sdk::buckets::replication_helper::replication_status;
    for hidden in [true, false] {
        let (client, capture) = setup().await;
        let source = capture.simulator.seed("helper-hidden-source");
        let destination = capture.simulator.seed("helper-hidden-destination");
        if hidden {
            *capture.hidden.lock().unwrap() = Some(source.as_str().to_owned());
        } else {
            *capture.fail_read.lock().unwrap() = Some(source.as_str().to_owned());
        }
        assert_eq!(
            replication_status(&client.buckets(), &source)
                .await
                .unwrap_err()
                .kind(),
            b2_sdk::ErrorKind::ReplicationUnreadable
        );
        let error = setup_replication(
            &client.buckets(),
            &source,
            &client.buckets(),
            &destination,
            "key",
            "dest",
            ReplicationOptions::default(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::ReplicationUnreadable);
        assert!(
            !capture
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|(path, _)| path.ends_with("b2_update_bucket"))
        );
    }
}

#[tokio::test]
async fn bucket_replication_helper_r7_option_mapping_and_defaults() {
    let (client, capture) = setup().await;
    let source = capture.simulator.seed("helper-options-source");
    let destination = capture.simulator.seed("helper-options-destination");
    let mut options = ReplicationOptions::default();
    options.file_name_prefix = "logs/".into();
    options.include_existing_files = true;
    options.priority = Some(25);
    let result = setup_replication(
        &client.buckets(),
        &source,
        &client.buckets(),
        &destination,
        "key",
        "dest",
        options.clone(),
    )
    .await
    .unwrap();
    let rule = &result
        .source
        .as_replication_source
        .unwrap()
        .replication_rules[0];
    assert_eq!(
        rule.replication_rule_name,
        format!("replicate-{}-3b434a36", destination.as_str())
    );
    assert_eq!(rule.destination_bucket_id, destination.as_str());
    assert_eq!(rule.file_name_prefix, "logs/");
    assert!(rule.include_existing_files);
    assert!(rule.is_enabled);
    assert_eq!(rule.priority, 25);

    capture.calls.lock().unwrap().clear();
    let repeated = setup_replication(
        &client.buckets(),
        &source,
        &client.buckets(),
        &destination,
        "key",
        "dest",
        options.clone(),
    )
    .await
    .unwrap();
    assert_eq!(
        repeated
            .source
            .as_replication_source
            .unwrap()
            .replication_rules[0],
        *rule
    );

    options.priority = Some(26);
    let error = setup_replication(
        &client.buckets(),
        &source,
        &client.buckets(),
        &destination,
        "key",
        "dest",
        options,
    )
    .await
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("existing replication rule conflicts")
    );
    assert!(
        !capture
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(path, _)| path.ends_with("b2_update_bucket"))
    );
}
#[tokio::test]
async fn replication_helper_priority_adds_five_and_saturates() {
    for (old, expected) in [(12, 17), (2_147_483_646u32, 2_147_483_647u32)] {
        let (client, capture) = setup().await;
        let source = capture.simulator.seed("helper-priority-source");
        let destination = capture.simulator.seed("helper-priority-destination");
        let raw = json!({"asReplicationSource":{"sourceApplicationKeyId":"key","replicationRules":[{"replicationRuleName":"existing","destinationBucketId":"other","isEnabled":true,"priority":old}]}});
        client
            .buckets()
            .update(&source, {
                let mut update = BucketUpdate::default();
                update.replication_configuration = Some(raw);
                update
            })
            .await
            .unwrap();
        let result = setup_replication(
            &client.buckets(),
            &source,
            &client.buckets(),
            &destination,
            "key",
            "dest",
            ReplicationOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            result
                .source
                .as_replication_source
                .unwrap()
                .replication_rules[1]
                .priority,
            expected
        );
    }
}
#[tokio::test]
async fn replication_helper_conflicting_named_rule_and_third_rule_send_no_updates() {
    for disabled in [false, true] {
        let (client, capture) = setup().await;
        let source = capture.simulator.seed("helper-rule-conflict-source");
        let destination = capture.simulator.seed("helper-rule-conflict-destination");
        let raw = json!({"asReplicationSource":{"sourceApplicationKeyId":"key","replicationRules":[{"replicationRuleName":"same","destinationBucketId":destination.as_str(),"fileNamePrefix":if disabled { "" } else { "old/" },"isEnabled":!disabled,"priority":128}]}});
        client
            .buckets()
            .update(&source, {
                let mut update = BucketUpdate::default();
                update.replication_configuration = Some(raw);
                update
            })
            .await
            .unwrap();
        capture.calls.lock().unwrap().clear();
        let mut options = ReplicationOptions::default();
        options.name = Some("same".into());
        let error = setup_replication(
            &client.buckets(),
            &source,
            &client.buckets(),
            &destination,
            "key",
            "dest",
            options,
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
        assert!(
            !capture
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|(path, _)| path.ends_with("b2_update_bucket"))
        );
    }
    let (client, capture) = setup().await;
    let source = capture.simulator.seed("helper-full-source");
    let destination = capture.simulator.seed("helper-full-destination");
    let rule = json!({"replicationRuleName":"a","destinationBucketId":"other","isEnabled":true});
    let raw = json!({"asReplicationSource":{"sourceApplicationKeyId":"key","replicationRules":[rule.clone(),rule]}});
    client
        .buckets()
        .update(&source, {
            let mut update = BucketUpdate::default();
            update.replication_configuration = Some(raw);
            update
        })
        .await
        .unwrap();
    capture.calls.lock().unwrap().clear();
    assert_eq!(
        setup_replication(
            &client.buckets(),
            &source,
            &client.buckets(),
            &destination,
            "key",
            "dest",
            ReplicationOptions::default()
        )
        .await
        .unwrap_err()
        .kind(),
        b2_sdk::ErrorKind::InvalidConfig
    );
    assert!(
        !capture
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(path, _)| path.ends_with("b2_update_bucket"))
    );
}
#[tokio::test]
async fn replication_helper_accepts_different_client_contexts() {
    let (source_client, source_capture) = setup().await;
    let (destination_client, destination_capture) = setup().await;
    let source = source_capture.simulator.seed("helper-cross-source");
    destination_capture.simulator.seed("unused");
    let destination = destination_capture
        .simulator
        .seed("helper-cross-destination");
    setup_replication(
        &source_client.buckets(),
        &source,
        &destination_client.buckets(),
        &destination,
        "key",
        "dest",
        ReplicationOptions::default(),
    )
    .await
    .unwrap();
    assert!(
        source_capture
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(p, v)| p.ends_with("b2_update_bucket") && v["bucketId"] == source.as_str())
    );
    assert!(
        destination_capture
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(p, v)| p.ends_with("b2_update_bucket") && v["bucketId"] == destination.as_str())
    );
}

#[test]
fn replication_limits_document_their_sources() {
    let helper = include_str!("../src/buckets/replication_helper.rs");
    let config = include_str!("../src/buckets/replication.rs");
    assert!(helper.contains("github.com/Backblaze/blazer/blob/cc4052204b1728ced3f93c9e512083383f984058/b2/replication.go"));
    assert!(
        config
            .contains("help.backblaze.com/hc/en-us/articles/13721894992155-Cloud-Replication-FAQ")
    );
}

#[tokio::test]
async fn replica_setup_rejects_missing_bucket_and_empty_rule_name_without_writes() {
    let (client, capture) = setup().await;
    let source = capture.simulator.seed("replica-source");
    let destination = capture.simulator.seed("replica-destination");
    let missing = b2_sdk::types::BucketId::new("missing").unwrap();
    let mut empty_name = ReplicationOptions::default();
    empty_name.name = Some(String::new());
    for (target, options, kind) in [
        (
            &missing,
            ReplicationOptions::default(),
            b2_sdk::ErrorKind::ReplicationUnreadable,
        ),
        (&destination, empty_name, b2_sdk::ErrorKind::InvalidConfig),
    ] {
        let error = setup_replication(
            &client.buckets(),
            &source,
            &client.buckets(),
            target,
            "source-key",
            "destination-key",
            options,
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), kind);
    }
    assert!(
        !capture
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(path, _)| path.ends_with("b2_update_bucket"))
    );
}

#[tokio::test]
async fn non_object_replication_sides_return_serialization_errors() {
    for source_side in [false, true] {
        let (client, capture) = setup().await;
        let source = capture.simulator.seed("non-object-source");
        let destination = capture.simulator.seed("non-object-destination");
        let (target, config) = if source_side {
            (&source, json!({"asReplicationSource": ["", []]}))
        } else {
            (&destination, json!({"asReplicationDestination": [{}]}))
        };
        *capture.non_object.lock().unwrap() = Some((target.as_str().to_owned(), config));
        let error = setup_replication(
            &client.buckets(),
            &source,
            &client.buckets(),
            &destination,
            "source-key",
            "dest-key",
            ReplicationOptions::default(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
        assert!(
            !capture
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|(path, _)| path.ends_with("b2_update_bucket"))
        );
    }
}
