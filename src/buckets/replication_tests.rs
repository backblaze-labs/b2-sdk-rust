use super::*;
use crate::buckets::{BucketCreate, BucketUpdate};
use crate::types::bucket::{ListBucketsResponse, ReadAuthorized};
use serde_json::json;

#[test]
fn replication_configuration_encodes_sides_and_validates_rule_limits() {
    let rule = ReplicationRule::new("images", "destination-id");
    let config = ReplicationConfiguration::new(
        Some(ReplicationSource::new("source-key", vec![rule.clone()])),
        Some(ReplicationDestination::new(BTreeMap::from([(
            "source-key".into(),
            "destination-key".into(),
        )]))),
    );
    let expected = json!({
        "asReplicationSource": {"sourceApplicationKeyId": "source-key", "replicationRules": [{
            "replicationRuleName": "images", "destinationBucketId":"destination-id",
            "fileNamePrefix":"", "includeExistingFiles":false, "isEnabled":true, "priority":128
        }]},
        "asReplicationDestination":{"sourceToDestinationKeyMapping":{"source-key":"destination-key"}}
    });
    let create = BucketCreate::default()
        .with_replication_configuration(config.clone())
        .unwrap();
    let update = BucketUpdate::default()
        .with_replication_configuration(config)
        .unwrap();
    assert_eq!(create.replication_configuration.as_ref(), Some(&expected));
    assert_eq!(
        update.replication_configuration,
        create.replication_configuration
    );
    assert!(validate_configuration(Some(&expected)).is_ok());
    assert!(validate_configuration(None).is_ok());

    for (bad, message) in [
        (json!(false), "invalid replication configuration"),
        (json!({}), "empty replication configuration"),
        (
            json!({"asReplicationDestination":{"sourceToDestinationKeyMapping":{}}}),
            "empty replication destination mapping",
        ),
        (
            json!({"asReplicationSource":{"sourceApplicationKeyId":"source-key","replicationRules":[rule.clone(),rule.clone(),rule]}}),
            "invalid replication rules",
        ),
    ] {
        let error = validate_configuration(Some(&bad)).unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
        assert!(error.to_string().contains(message));
    }
}

#[test]
fn replication_read_hides_values_without_authority_and_rejects_invalid_shapes() {
    let listing: ListBucketsResponse = serde_json::from_str(include_str!(
        "../../tests/fixtures/v4/list_buckets_full_settings.json"
    ))
    .unwrap();
    let mut bucket = listing.buckets.into_iter().next().unwrap();
    bucket.replication_configuration = None;
    assert_eq!(
        bucket.typed_replication_configuration().unwrap(),
        ReplicationRead::Absent
    );
    bucket.replication_configuration = Some(ReadAuthorized {
        is_client_authorized_to_read: false,
        value: Some(json!(false)),
    });
    assert_eq!(
        bucket.typed_replication_configuration().unwrap(),
        ReplicationRead::Hidden
    );
    bucket
        .replication_configuration
        .as_mut()
        .unwrap()
        .is_client_authorized_to_read = true;
    let error = bucket.typed_replication_configuration().unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::Serialization);
    bucket.replication_configuration.as_mut().unwrap().value = None;
    assert_eq!(
        bucket.typed_replication_configuration().unwrap(),
        ReplicationRead::Absent
    );
    bucket.replication_configuration.as_mut().unwrap().value = Some(json!({}));
    assert_eq!(
        bucket.typed_replication_configuration().unwrap(),
        ReplicationRead::Visible(ReplicationConfiguration::default())
    );
}
