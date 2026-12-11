use super::*;
use serde_json::json;

#[test]
fn lifecycle_rule_accessors_and_create_encode_the_documented_fields() {
    let rule = LifecycleRule::new("logs/")
        .with_days_from_uploading_to_hiding(Some(2))
        .with_days_from_hiding_to_deleting(Some(7))
        .with_days_from_starting_to_canceling(Some(3));
    assert_eq!(
        (
            rule.prefix(),
            rule.days_from_uploading_to_hiding(),
            rule.days_from_hiding_to_deleting(),
            rule.days_from_starting_to_canceling()
        ),
        ("logs/", Some(2), Some(7), Some(3))
    );
    let create = BucketCreate::default()
        .with_lifecycle_rules(vec![rule])
        .unwrap();
    assert_eq!(
        create.lifecycle_rules.unwrap(),
        [json!({
            "fileNamePrefix": "logs/",
            "daysFromUploadingToHiding": 2,
            "daysFromHidingToDeleting": 7,
            "daysFromStartingToCancelingUnfinishedLargeFiles": 3,
        })]
    );
}

#[test]
fn lifecycle_edits_preserve_unchanged_wire_rules_and_normalize_changed_rules() {
    let listing: crate::types::bucket::ListBucketsResponse = serde_json::from_str(include_str!(
        "../../tests/fixtures/v4/list_buckets_full_settings.json"
    ))
    .unwrap();
    let mut bucket = listing.buckets.into_iter().next().unwrap();
    bucket.lifecycle_rules = vec![json!({
        "fileNamePrefix": "old/",
        "daysFromHidingToDeleting": 7,
        "futureField": true,
    })];
    let mut typed = bucket.typed_lifecycle_rules().unwrap();
    assert_eq!(typed.rules()[0].days_from_hiding_to_deleting(), Some(7));
    let unchanged = BucketUpdate::default()
        .with_lifecycle_rules(typed.clone())
        .unwrap();
    assert_eq!(unchanged.lifecycle_rules.unwrap(), bucket.lifecycle_rules);

    let rule = &mut typed.rules_mut()[0];
    *rule = rule.clone().with_prefix("new/");
    *rule = rule.clone().with_days_from_uploading_to_hiding(Some(2));
    *rule = rule.clone().with_days_from_hiding_to_deleting(None);
    *rule = rule.clone().with_days_from_starting_to_canceling(Some(4));
    let changed = BucketUpdate::default().with_lifecycle_rules(typed).unwrap();
    assert_eq!(
        changed.lifecycle_rules.unwrap(),
        [json!({
            "fileNamePrefix": "new/",
            "daysFromUploadingToHiding": 2,
            "daysFromStartingToCancelingUnfinishedLargeFiles": 4,
        })]
    );
    bucket.lifecycle_rules = vec![json!({"fileNamePrefix": false})];
    let error = bucket.typed_lifecycle_rules().unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::Serialization);
}

#[test]
fn lifecycle_validation_rejects_bad_shapes_and_nonpositive_day_counts() {
    assert!(validate_rules(None).is_ok());
    assert!(
        validate_rules(Some(&[
            json!({"fileNamePrefix":"", "daysFromHidingToDeleting": 1})
        ]))
        .is_ok()
    );
    for (rule, message) in [
        (json!({"fileNamePrefix": false}), "invalid lifecycle rule"),
        (
            json!({"fileNamePrefix": ""}),
            "at least one positive day count",
        ),
        (
            json!({"fileNamePrefix": "", "daysFromHidingToDeleting": 0}),
            "at least one positive day count",
        ),
    ] {
        let error = validate_rules(Some(&[rule])).unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
        assert!(error.to_string().contains(message));
    }
}
