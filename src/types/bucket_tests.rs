use super::*;

#[test]
fn captured_identity_stays_bound_to_the_original_bucket_and_off_the_wire() {
    let listing: ListBucketsResponse = serde_json::from_str(include_str!(
        "../../tests/fixtures/v4/list_buckets_full_settings.json"
    ))
    .unwrap();
    let mut bucket = listing.buckets.into_iter().next().unwrap();
    assert!(bucket.bucket_ref().is_none());
    let unbound = bucket.clone();
    bucket.capture_identity();
    assert_eq!(bucket, unbound);
    assert_eq!(
        serde_json::to_value(&bucket).unwrap(),
        serde_json::to_value(&unbound).unwrap()
    );

    bucket.bucket_name = "modified".into();
    bucket.bucket_id = BucketId::new("changed-id").unwrap();
    let reference = bucket.bucket_ref().unwrap();
    assert_eq!(reference.id(), &unbound.bucket_id);
    assert_eq!(reference.name().as_str(), unbound.bucket_name);
    assert_ne!(bucket, unbound);
}
