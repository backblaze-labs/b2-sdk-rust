use super::Secret;
use zeroize::Zeroize;

struct Probe {
    bytes: [u8; 4],
    dropped_zeroed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl AsRef<[u8]> for Probe {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl PartialEq for Probe {
    fn eq(&self, _: &Self) -> bool {
        panic!("ordinary value equality was used")
    }
}

impl Zeroize for Probe {
    fn zeroize(&mut self) {
        self.bytes.zeroize();
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.dropped_zeroed
            .store(self.bytes == [0; 4], std::sync::atomic::Ordering::SeqCst);
    }
}

#[test]
fn secret_comparison_uses_bytes_and_drop_clears_buffer() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let cleared = Arc::new(AtomicBool::new(false));
    let left = Secret::new(Probe {
        bytes: *b"same",
        dropped_zeroed: cleared.clone(),
    });
    let right = Secret::new(Probe {
        bytes: *b"same",
        dropped_zeroed: Arc::new(AtomicBool::new(false)),
    });
    assert!(left == right);
    let different = Secret::new(Probe {
        bytes: *b"diff",
        dropped_zeroed: Arc::new(AtomicBool::new(false)),
    });
    assert!(
        left != different,
        "different secret bytes must compare unequal"
    );
    assert_ne!(
        Secret::new("abc".to_string()),
        Secret::new("abcd".to_string())
    );
    drop(left);
    assert!(
        cleared.load(Ordering::SeqCst),
        "secret buffer was not zeroed before drop"
    );
}

#[test]
fn debug_and_display_redact() {
    let s = Secret::new("hunter2".to_string());
    assert_eq!(format!("{s:?}"), "Secret([REDACTED])");
    assert_eq!(format!("{s}"), "[REDACTED]");
    assert!(!format!("{s:?} {s}").contains("hunter2"));
}

#[test]
fn signed_query_redaction_preserves_ordinary_url_details() {
    for name in ["Authorization", "token", "%41uthorization"] {
        let url =
            format!("https://example.test/path?part=2&{name}=secret-canary&token=second-canary");
        let clean = super::redact_url(&url);
        assert!(!clean.contains("secret-canary"));
        assert!(!clean.contains("second-canary"));
        assert!(clean.contains("https://example.test/path?part=2&"));
        assert!(clean.contains("[REDACTED]"));
    }
    let plain = "https://example.test/path?fileId=public-id";
    assert_eq!(super::redact_url(plain), plain);
}

#[test]
fn expose_returns_inner() {
    let s = Secret::new(42);
    assert_eq!(*s.expose(), 42);
}

#[test]
fn scheme_relative_endpoint_redacts_userinfo_and_keeps_the_host() {
    assert_eq!(
        super::redact_url("//fixture-user:fixture-password@example.test/b2api"),
        "//[REDACTED]@example.test/b2api"
    );
}

mod migrated_debug_secrets_tests {
    #[cfg(feature = "unstable-data-plane")]
    use b2_sdk::types::upload::UploadUrlResponse;
    use b2_sdk::{Secret, types::auth::AuthorizeAccountResponse};

    fn redacted(value: &impl std::fmt::Debug, secret: &str) {
        for output in [format!("{value:?}"), format!("{value:#?}")] {
            assert!(!output.contains(secret), "secret leaked in Debug");
            assert!(output.contains("[REDACTED]"), "missing redaction marker");
        }
    }

    #[test]
    fn account_response_debug_redacts_token() {
        let mut value: AuthorizeAccountResponse = serde_json::from_str(include_str!(
            "transport/fixtures/authorize_account_master.json"
        ))
        .unwrap();
        value.authorization_token = "account-token-canary".into();
        redacted(&value, "account-token-canary");
    }

    #[cfg(feature = "unstable-data-plane")]
    #[test]
    fn upload_response_debug_redacts_token_and_url() {
        let value: UploadUrlResponse = serde_json::from_value(serde_json::json!({
        "bucketId":"bucket", "uploadUrl":"https://example.invalid/?Authorization=upload-token-canary", "authorizationToken":"upload-token-canary"
    })).unwrap();
        redacted(&value, "upload-token-canary");
        assert!(format!("{value:?}").contains("example.invalid"));
    }

    #[test]
    fn secret_debug_and_display_use_redaction_marker() {
        let value = Secret::new("key-canary".to_owned());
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
        assert!(format!("{value:?}").contains("api.backblazeb2.com"));
    }

    #[test]
    fn account_response_serializes() {
        let mut value: AuthorizeAccountResponse = serde_json::from_str(include_str!(
            "transport/fixtures/authorize_account_master.json"
        ))
        .unwrap();
        value.authorization_token = "wire-token-canary".into();
        assert!(
            serde_json::to_value(&value)
                .unwrap()
                .get("authorizationToken")
                .is_none()
        );
        redacted(&value, "wire-token-canary");
    }

    #[test]
    fn ordinary_serialization_omits_session_and_response_tokens() {
        let response: AuthorizeAccountResponse = serde_json::from_str(include_str!(
            "transport/fixtures/authorize_account_master.json"
        ))
        .unwrap();
        let session: b2_sdk::auth::StoredSession = serde_json::from_value(serde_json::json!({
        "applicationKeyId":"key-id", "accountId":"account", "authorizationToken":"stored-token-canary",
        "apiUrl":"https://api.backblazeb2.com", "downloadUrl":"https://f000.backblazeb2.com",
        "s3ApiUrl":"https://s3.backblazeb2.com", "recommendedPartSize":5000000,
        "absoluteMinimumPartSize":5000000, "allowed":{"buckets":null,"capabilities":[],"namePrefix":null}
    })).unwrap();
        let response_json = serde_json::to_string(&response).unwrap();
        let session_json = serde_json::to_string(&session).unwrap();
        assert!(!response_json.contains("authorizationToken"));
        assert!(!response_json.contains(&response.authorization_token));
        assert!(!session_json.contains("authorizationToken"));
        assert!(!session_json.contains("stored-token-canary"));
    }

    #[cfg(feature = "unstable-data-plane")]
    #[test]
    fn upload_token_requires_explicit_access() {
        let upload: UploadUrlResponse = serde_json::from_value(serde_json::json!({"bucketId":"bucket", "uploadUrl":"https://example.invalid/?Authorization=wire-token-canary", "authorizationToken":"wire-token-canary"})).unwrap();
        assert_eq!(upload.authorization_token.expose(), "wire-token-canary");
        assert_eq!(
            upload.upload_url,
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
        let mut value: AuthorizeAccountResponse = serde_json::from_str(include_str!(
            "transport/fixtures/authorize_account_master.json"
        ))
        .unwrap();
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
        let value: AuthorizeAccountResponse = serde_json::from_str(include_str!(
            "transport/fixtures/authorize_account_master.json"
        ))
        .unwrap();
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
        assert_eq!(
            b2_sdk::Error::from(error).kind(),
            b2_sdk::ErrorKind::Transport
        );
    }

    #[cfg(feature = "unstable-data-plane")]
    #[test]
    fn diagnostics_hide_only_credential_components() {
        for url in [
            "https://key:pa ss@api.backblazeb2.com/path",
            "//key:pa ss@api.backblazeb2.com/path",
            "https://api.backblazeb2.com/?X-Amz-Security-Token=pa%20ss",
            "https://api.backblazeb2.com/?Signature=pa%20ss",
            "https://api.backblazeb2.com/?X-Amz-Signature=pa%20ss&part=1",
        ] {
            let value: UploadUrlResponse = serde_json::from_value(serde_json::json!({
                "bucketId":"bucket", "uploadUrl":url, "authorizationToken":"wire-secret"
            }))
            .unwrap();
            let output = format!("{value:?}");
            assert!(!output.contains("pa ss") && !output.contains("pa%20ss"));
            assert!(output.contains("api.backblazeb2.com"));
        }
    }

    #[test]
    fn validation_diagnostics_preserve_unsigned_parts_of_signed_urls() {
        for url in [
            "https://bad host/path?token=credential-canary",
            "/path?token=credential-canary",
            "http://api.backblazeb2.com/path?token=credential-canary",
            "https://api.backblazeb2.com:8443/path?token=credential-canary",
            "https://rejected.invalid/path?token=credential-canary",
            "https://key:credential-canary@api.backblazeb2.com/path",
        ] {
            let error =
                b2_sdk::transport::host::validate(url, b2_sdk::transport::HostPolicy::Strict)
                    .unwrap_err();
            let output = format!("{error:?} {error}");
            assert!(!output.contains("credential-canary"));
            assert!(
                output.contains("/path"),
                "missing endpoint diagnostic: {output}"
            );
        }
    }

    #[test]
    fn malformed_userinfo_delimiters_are_not_echoed() {
        use b2_sdk::transport::host::{HostPolicy, validate};
        for delimiter in ['/', '?', '#'] {
            let canary = format!("prefix{delimiter}suffix");
            let url = format!("https://key:{canary}@api.backblazeb2.com/endpoint");
            let error = validate(&url, HostPolicy::Strict).unwrap_err();
            assert!(!format!("{error:?} {error}").contains(&canary));
        }
    }

    #[cfg(feature = "reqwest-backend")]
    #[tokio::test]
    async fn truncated_signed_response_redacts_query_and_has_unknown_outcome() {
        use b2_sdk::transport::{HttpTransport, ReqwestTransport, host::HostPolicy};
        use std::io::{Read, Write};
        use std::time::Duration;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut peer, _) = listener.accept().unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            assert!(peer.read(&mut [0; 4096]).unwrap() > 0);
            peer.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\nabc",
            )
            .unwrap();
        });
        let transport = ReqwestTransport::new(HostPolicy::Danger).unwrap();
        let request =
            http::Request::get(format!("http://{address}/body?Authorization=body-canary"))
                .body(bytes::Bytes::new())
                .unwrap();
        let error = tokio::time::timeout(Duration::from_secs(5), transport.execute(request))
            .await
            .unwrap()
            .unwrap_err();
        server.join().unwrap();
        let output = format!("{error:?} {error}");
        assert!(output.contains("reading response body"));
        assert!(output.contains(&format!("{address}/body")));
        assert!(!output.contains("body-canary"));
        assert_eq!(
            b2_sdk::Error::from(error).kind(),
            b2_sdk::ErrorKind::Timeout
        );
    }
}
