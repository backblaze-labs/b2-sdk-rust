use super::*;

#[test]
fn account_debug_redacts_the_credential_and_all_three_endpoint_queries() {
    let mut reply: AuthorizeAccountResponse = serde_json::from_str(include_str!(
        "../../tests/fixtures/v4/authorize_account_master.json"
    ))
    .unwrap();
    reply.authorization_token = "account-token-canary".into();
    let storage = &mut reply.api_info.storage_api;
    storage.api_url = "https://api.example.invalid/?token=api-query-canary".into();
    storage.download_url = "https://download.example.invalid/?token=download-query-canary".into();
    storage.s3_api_url = "https://s3.example.invalid/?token=s3-query-canary".into();

    let debug = format!("{reply:?}");
    for part in [
        "[REDACTED]",
        "api.example.invalid",
        "download.example.invalid",
        "s3.example.invalid",
    ] {
        assert!(debug.contains(part), "missing safe diagnostic {part}");
    }
    for part in [
        "account-token-canary",
        "api-query-canary",
        "download-query-canary",
        "s3-query-canary",
    ] {
        assert!(!debug.contains(part), "credential appeared in Debug");
    }
}
