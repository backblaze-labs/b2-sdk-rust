#[test]
fn r1_ids_do_not_convert_implicitly() {
    trybuild::TestCases::new().compile_fail("tests/ui/id_mismatch.rs");
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn list_has_no_secret_field() {
    trybuild::TestCases::new().compile_fail("tests/ui/listed_key_secret.rs");
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn key_scope_requires_bucket_id_type() {
    trybuild::TestCases::new().compile_fail("tests/ui/key_scope_string.rs");
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn customer_key_fingerprint_is_private() {
    trybuild::TestCases::new().compile_fail("tests/ui/customer_key_fingerprint.rs");
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn sse_customer_key_is_not_default_serializable_or_displayable() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/sse_key_default.rs");
    cases.compile_fail("tests/ui/sse_key_serialize.rs");
    cases.compile_fail("tests/ui/sse_key_display.rs");
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn copy_metadata_and_part_options_cannot_accept_inapplicable_fields() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/copy_metadata_fields.rs");
    cases.compile_fail("tests/ui/copy_part_metadata.rs");
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn cors_max_age_cannot_be_negative() {
    trybuild::TestCases::new().compile_fail("tests/ui/cors_negative_age.rs");
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn lifecycle_day_count_cannot_be_negative() {
    trybuild::TestCases::new().compile_fail("tests/ui/lifecycle_negative_days.rs");
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn authorized_url_rejects_loose_bucket_identifiers() {
    trybuild::TestCases::new().compile_fail("tests/ui/auth_url_loose_args.rs");
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn bucket_ref_cannot_be_constructed_or_mutated_externally() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/bucket_ref_literal.rs");
    cases.compile_fail("tests/ui/bucket_ref_mutation.rs");
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn governance_bypass_has_no_client_level_switch() {
    trybuild::TestCases::new().compile_fail("tests/ui/client_level_bypass.rs");
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn upload_url_response_is_not_serializable() {
    trybuild::TestCases::new().compile_fail("tests/ui/upload_url_serialize.rs");
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn sse_c_default_rejected_at_compile_time() {
    trybuild::TestCases::new().compile_fail("tests/ui/client_default_sse_c.rs");
}

#[test]
fn bucket_update_rejects_external_struct_literals() {
    trybuild::TestCases::new().compile_fail("tests/ui/bucket_update_literal.rs");
}

#[test]
fn bucket_update_default_supports_public_field_assignment() {
    let mut update = b2_sdk::buckets::BucketUpdate::default();
    update.if_revision_is = Some(7);
    assert_eq!(update.if_revision_is, Some(7));
    #[cfg(feature = "unstable-data-plane")]
    {
        update.file_lock_enabled = Some(true);
        assert_eq!(update.file_lock_enabled, Some(true));
    }
}
