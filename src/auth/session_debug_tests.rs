#[test]
fn session_debug_redacts_credentials_in_endpoints() {
    let response: crate::types::auth::AuthorizeAccountResponse = serde_json::from_str(
        include_str!("../../tests/fixtures/v4/authorize_account_master.json"),
    )
    .unwrap();
    let session = super::AuthSession::new(
        response.account_id,
        "session-canary".into(),
        "https://api.backblazeb2.com/?Authorization=session-canary".into(),
        "https://f000.backblazeb2.com/?Authorization=session-canary".into(),
        "https://s3.backblazeb2.com/?Authorization=session-canary".into(),
        5000000,
        5000000,
        response.api_info.storage_api.allowed,
        None,
    );
    for output in [format!("{session:?}"), format!("{session:#?}")] {
        assert!(!output.contains("session-canary"));
        for host in [
            "api.backblazeb2.com",
            "f000.backblazeb2.com",
            "s3.backblazeb2.com",
        ] {
            assert!(output.contains(host));
        }
        assert!(output.contains("[REDACTED]"));
    }
}
