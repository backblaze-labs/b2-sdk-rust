use b2_sdk::{
    Secret,
    types::{auth::AuthorizeAccountResponse, upload::UploadUrlResponse},
};

fn redacted(value: &impl std::fmt::Debug, secret: &str) {
    for output in [format!("{value:?}"), format!("{value:#?}")] {
        assert!(!output.contains(secret), "secret leaked in Debug");
        assert!(output.contains("[REDACTED]"), "missing redaction marker");
    }
}

#[test]
fn account_response_debug_redacts_token() {
    let mut value: AuthorizeAccountResponse =
        serde_json::from_str(include_str!("fixtures/v4/authorize_account_master.json")).unwrap();
    value.authorization_token = "account-token-canary".into();
    redacted(&value, "account-token-canary");
}

#[test]
fn upload_response_debug_redacts_token_and_url() {
    let value: UploadUrlResponse = serde_json::from_value(serde_json::json!({
        "bucketId":"bucket", "uploadUrl":"https://example.invalid/upload-token-canary", "authorizationToken":"upload-token-canary"
    })).unwrap();
    redacted(&value, "upload-token-canary");
}

#[test]
fn secret_debug_and_display_use_redaction_marker() {
    let value = Secret::new("key-canary");
    redacted(&value, "key-canary");
    assert_eq!(format!("{value}"), "[REDACTED]");
}
