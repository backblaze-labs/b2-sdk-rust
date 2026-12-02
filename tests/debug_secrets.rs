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
        "bucketId":"bucket", "uploadUrl":"https://example.invalid/?Authorization=upload-token-canary", "authorizationToken":"upload-token-canary"
    })).unwrap();
    redacted(&value, "upload-token-canary");
}

#[test]
fn secret_debug_and_display_use_redaction_marker() {
    let value = Secret::new("key-canary");
    redacted(&value, "key-canary");
    assert_eq!(format!("{value}"), "[REDACTED]");
}

#[test]
fn stored_session_debug_redacts_token() {
    let value: b2_sdk::auth::store::StoredSession = serde_json::from_value(serde_json::json!({
        "applicationKeyId":"key-id", "accountId":"account", "authorizationToken":"stored-token-canary",
        "apiUrl":"https://api.backblazeb2.com/?Authorization=stored-token-canary", "downloadUrl":"https://f000.backblazeb2.com/?Authorization=stored-token-canary",
        "s3ApiUrl":"https://s3.backblazeb2.com/?Authorization=stored-token-canary", "recommendedPartSize":5000000,
        "absoluteMinimumPartSize":5000000, "allowed":{"buckets":null,"capabilities":[],"namePrefix":null}
    })).unwrap();
    redacted(&value, "stored-token-canary");
}

#[test]
fn response_serialization_still_carries_explicit_wire_credentials() {
    let mut value: AuthorizeAccountResponse =
        serde_json::from_str(include_str!("fixtures/v4/authorize_account_master.json")).unwrap();
    value.authorization_token = "wire-token-canary".into();
    assert_eq!(
        serde_json::to_value(&value).unwrap()["authorizationToken"],
        "wire-token-canary"
    );
    redacted(&value, "wire-token-canary");
    let upload: UploadUrlResponse = serde_json::from_value(serde_json::json!({"bucketId":"bucket", "uploadUrl":"https://example.invalid/?Authorization=wire-token-canary", "authorizationToken":"wire-token-canary"})).unwrap();
    let json = serde_json::to_value(&upload).unwrap();
    assert_eq!(json["authorizationToken"], "wire-token-canary");
    assert_eq!(
        json["uploadUrl"],
        "https://example.invalid/?Authorization=wire-token-canary"
    );
    redacted(&upload, "wire-token-canary");
}

#[test]
fn invalid_endpoint_errors_do_not_echo_credentials() {
    for url in [
        "https://bad host/?token=path-token-canary",
        "relative/?token=path-token-canary",
        "/?token=path-token-canary",
    ] {
        let error =
            b2_sdk::transport::host::validate(url, b2_sdk::transport::host::HostPolicy::Strict)
                .unwrap_err();
        assert!(!format!("{error:?} {error}").contains("path-token-canary"));
    }
}

#[test]
fn rejected_host_errors_preserve_hostname() {
    let error = b2_sdk::transport::host::validate(
        "https://host-token-canary.invalid/path",
        b2_sdk::transport::host::HostPolicy::Strict,
    )
    .unwrap_err();
    assert!(format!("{error:?} {error}").contains("host-token-canary.invalid"));
}

#[test]
fn account_endpoint_debug_does_not_echo_credentials() {
    let mut value: AuthorizeAccountResponse =
        serde_json::from_str(include_str!("fixtures/v4/authorize_account_master.json")).unwrap();
    value.api_info.storage_api.api_url =
        "https://api.backblazeb2.com/?token=endpoint-canary".into();
    value.api_info.storage_api.download_url =
        "https://f000.backblazeb2.com/?token=endpoint-canary".into();
    value.api_info.storage_api.s3_api_url =
        "https://s3.backblazeb2.com/?token=endpoint-canary".into();
    redacted(&value, "endpoint-canary");
    redacted(&value.api_info, "endpoint-canary");
    redacted(&value.api_info.storage_api, "endpoint-canary");
}

#[cfg(feature = "reqwest-backend")]
#[tokio::test]
async fn transport_errors_do_not_echo_credential_urls() {
    use b2_sdk::transport::{HttpTransport, ReqwestTransport, host::HostPolicy};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
    let request = http::Request::get(format!(
        "http://{address}/?Authorization=upload-token-canary"
    ))
    .body(bytes::Bytes::new())
    .unwrap();
    let error = transport.execute(request).await.unwrap_err();
    assert!(!format!("{error:?} {error}").contains("upload-token-canary"));
    assert!(
        error.to_string().contains("ConnectionRefused"),
        "connection failure cause was lost"
    );
}

#[test]
fn rejected_port_errors_preserve_port() {
    let error = b2_sdk::transport::host::validate(
        "https://api.backblazeb2.com:54321/path",
        b2_sdk::transport::HostPolicy::Strict,
    )
    .unwrap_err();
    assert!(format!("{error:?} {error}").contains("54321"));
}

#[test]
fn ordinary_endpoint_debug_preserves_urls() {
    let value: AuthorizeAccountResponse =
        serde_json::from_str(include_str!("fixtures/v4/authorize_account_master.json")).unwrap();
    let output = format!("{value:?}");
    assert!(output.contains(&value.api_info.storage_api.api_url));
    assert!(output.contains(&value.api_info.storage_api.download_url));
    assert!(output.contains(&value.api_info.storage_api.s3_api_url));
}

#[cfg(feature = "reqwest-backend")]
#[tokio::test]
async fn ordinary_connection_failure_preserves_url() {
    use b2_sdk::transport::{HttpTransport, ReqwestTransport, host::HostPolicy};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let url = format!("http://{address}/plain-diagnostic-path");
    let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
    let error = transport
        .execute(http::Request::get(&url).body(bytes::Bytes::new()).unwrap())
        .await
        .unwrap_err();
    assert!(format!("{error:?} {error}").contains(&url));
}
