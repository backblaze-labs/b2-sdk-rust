use super::*;
use crate::types::bucket::{ListBucketsResponse, ReadAuthorized};
use serde_json::json;

#[test]
fn retention_updates_distinguish_keep_clear_and_a_valid_setting() {
    let retention =
        DefaultRetention::new(RetentionMode::Governance, RetentionPeriod::Days(7)).unwrap();
    assert_eq!(retention.mode(), &RetentionMode::Governance);
    assert_eq!(retention.period(), &RetentionPeriod::Days(7));
    assert_eq!(
        serde_json::to_value(RetentionUpdate::Keep).unwrap(),
        json!(null)
    );
    assert_eq!(
        serde_json::to_value(RetentionUpdate::Clear).unwrap(),
        json!({"mode": null})
    );
    let update = RetentionUpdate::Set(retention);
    assert!(!update.is_keep());
    assert!(validate_update(&update).is_ok());
    assert_eq!(
        serde_json::to_value(update).unwrap(),
        json!({
            "mode": "governance", "period": {"unit": "days", "duration": 7}
        })
    );
    let invalid =
        DefaultRetention::new(RetentionMode::Compliance, RetentionPeriod::Years(0)).unwrap_err();
    assert_eq!(invalid.kind(), crate::ErrorKind::InvalidConfig);
}

#[test]
fn object_lock_read_distinguishes_absent_hidden_enabled_and_invalid() {
    let listing: ListBucketsResponse = serde_json::from_str(include_str!(
        "../../tests/fixtures/v4/list_buckets_full_settings.json"
    ))
    .unwrap();
    let mut bucket = listing.buckets.into_iter().next().unwrap();
    bucket.file_lock_configuration = None;
    assert_eq!(
        bucket.typed_file_lock_configuration().unwrap(),
        FileLockRead::Absent
    );
    for (authorized, expected) in [(false, FileLockRead::Hidden), (true, FileLockRead::Absent)] {
        bucket.file_lock_configuration = Some(ReadAuthorized {
            is_client_authorized_to_read: authorized,
            value: None,
        });
        assert_eq!(bucket.typed_file_lock_configuration().unwrap(), expected);
    }
    let envelope = bucket.file_lock_configuration.as_mut().unwrap();
    envelope.value = Some(json!({"isFileLockEnabled":true, "defaultRetention":{"mode":null}}));
    assert_eq!(
        bucket.typed_file_lock_configuration().unwrap(),
        FileLockRead::Visible(FileLockConfiguration {
            is_file_lock_enabled: true,
            default_retention: None,
        })
    );
    bucket.file_lock_configuration.as_mut().unwrap().value = Some(
        json!({"isFileLockEnabled":true, "defaultRetention":{"mode":"compliance","period":{"unit":"years","duration":2}}}),
    );
    assert_eq!(
        bucket.typed_file_lock_configuration().unwrap(),
        FileLockRead::Visible(FileLockConfiguration {
            is_file_lock_enabled: true,
            default_retention: Some(
                DefaultRetention::new(RetentionMode::Compliance, RetentionPeriod::Years(2))
                    .unwrap()
            ),
        })
    );
    for malformed in [
        json!({"isFileLockEnabled":"yes"}),
        json!({"isFileLockEnabled":true, "defaultRetention":{"mode":"governance","period":{"unit":"weeks","duration":2}}}),
    ] {
        bucket.file_lock_configuration.as_mut().unwrap().value = Some(malformed);
        let error = bucket.typed_file_lock_configuration().unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Serialization);
    }
}
