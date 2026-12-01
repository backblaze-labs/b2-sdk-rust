#[test]
fn r1_ids_do_not_convert_implicitly() {
    trybuild::TestCases::new().compile_fail("tests/ui/id_mismatch.rs");
}

#[test]
fn list_has_no_secret_field() {
    trybuild::TestCases::new().compile_fail("tests/ui/listed_key_secret.rs");
}

#[test]
fn key_scope_requires_bucket_id_type() {
    trybuild::TestCases::new().compile_fail("tests/ui/key_scope_string.rs");
}

#[test]
fn customer_key_fingerprint_is_private() {
    trybuild::TestCases::new().compile_fail("tests/ui/customer_key_fingerprint.rs");
}
