//! Error classification tests (`foundation/errors-retries` R2, R4).
//!
//! These are in-crate so they can reach the `pub(crate)` constructors and `from_api_response`. R1
//! (size, `Send + Sync`, external-crate `match`) lives in `tests/errors.rs`; R3's re-auth column
//! lives in `src/client_tests.rs` next to `should_reauth`.

use super::{Error, ErrorKind};
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Response, StatusCode};
use std::time::Duration;

/// Builds a response with `status`, a raw `body` and the given headers.
fn resp(status: u16, body: &str, headers: &[(&str, &str)]) -> Response<Bytes> {
    let mut r = Response::new(Bytes::copy_from_slice(body.as_bytes()));
    *r.status_mut() = StatusCode::from_u16(status).unwrap();
    for (k, v) in headers {
        r.headers_mut().insert(
            HeaderName::from_bytes(k.as_bytes()).unwrap(),
            HeaderValue::from_str(v).unwrap(),
        );
    }
    r
}

// --- R2: the accessors over synthetic payloads -----------------------------

#[test]
fn server_text_display_strips_all_c0_controls() {
    let controls: String = (0_u8..32).map(char::from).collect();
    let body = serde_json::json!({"code": format!("bad{controls}code"), "message": format!("before{controls}after")}).to_string();
    let error = Error::from_api_response(&resp(400, &body, &[]));
    assert_eq!(
        error.to_string(),
        "B2 API error (HTTP 400 badcode): beforeafter"
    );
}

#[test]
fn missing_application_key_is_not_found_but_other_bad_requests_are_not() {
    let missing = Error::from_api_response(&resp(
        400,
        r#"{"code":"bad_request","message":"application key does not exist: key-id"}"#,
        &[],
    ));
    assert!(missing.is_not_found());
    let unrelated = Error::from_api_response(&resp(
        400,
        r#"{"code":"bad_request","message":"invalid application key"}"#,
        &[],
    ));
    assert!(!unrelated.is_not_found());
}

#[test]
fn r2_full_payload_parses_every_accessor() {
    let e = Error::from_api_response(&resp(
        503,
        r#"{"status":503,"code":"service_unavailable","message":"busy"}"#,
        &[("retry-after", "3"), ("x-bz-request-id", "req-abc123")],
    ));
    assert_eq!(e.kind(), ErrorKind::Api);
    assert_eq!(e.status(), Some(503));
    assert_eq!(e.b2_code(), Some("service_unavailable"));
    assert_eq!(e.request_id(), Some("req-abc123"));
    assert_eq!(e.retry_after(), Some(Duration::from_secs(3)));
    assert!(e.message().contains("busy"));
}

#[test]
fn r2_missing_code_is_none_not_default() {
    let e = Error::from_api_response(&resp(500, r#"{"status":500,"message":"oops"}"#, &[]));
    assert_eq!(e.status(), Some(500));
    assert_eq!(e.b2_code(), None, "a missing code is None, never a default");
    assert_eq!(e.request_id(), None);
    assert_eq!(e.retry_after(), None);
    assert!(e.message().contains("oops"));
}

#[test]
fn r2_non_json_body_is_omitted() {
    let e = Error::from_api_response(&resp(502, CANARY, &[]));
    assert_eq!(e.status(), Some(502));
    assert_eq!(e.b2_code(), None);
    assert_redacted(&e, CANARY);
    assert_eq!(e.message(), "B2 returned HTTP 502");
}

#[test]
fn r2_http_date_retry_after_is_ignored() {
    // blazer ignores a date and falls back to backoff; we parse integer seconds only (R2).
    let e = Error::from_api_response(&resp(
        429,
        r#"{"status":429,"code":"too_many_requests"}"#,
        &[("retry-after", "Wed, 21 Oct 2026 07:28:00 GMT")],
    ));
    assert_eq!(e.retry_after(), None, "an HTTP-date Retry-After is ignored");
    assert_eq!(e.b2_code(), Some("too_many_requests"));
}

#[test]
fn r2_nonpositive_retry_after_is_absent() {
    for raw in ["0", "-5", "not-a-number", " "] {
        let e = Error::from_api_response(&resp(503, "{}", &[("retry-after", raw)]));
        assert_eq!(e.retry_after(), None, "Retry-After {raw:?} must be absent");
    }
    let e = Error::from_api_response(&resp(503, "{}", &[("retry-after", "7")]));
    assert_eq!(e.retry_after(), Some(Duration::from_secs(7)));
}

// --- R4: source chain + secret canary over every kind ----------------------

#[test]
fn r4_source_chain_preserves_root_cause() {
    let io = std::io::Error::new(std::io::ErrorKind::BrokenPipe, "disk gone");
    let e = Error::serialization("could not parse").with_source(Box::new(io));
    let src = std::error::Error::source(&e).expect("source is preserved");
    let io = src
        .downcast_ref::<std::io::Error>()
        .expect("root cause is the wrapped io::Error");
    assert_eq!(io.kind(), std::io::ErrorKind::BrokenPipe);
}

const CANARY: &str = "TOKENMARKER_do_not_leak";

fn assert_redacted(error: &Error, secret: &str) {
    assert!(
        !error.to_string().contains(secret),
        "Display retained a canary"
    );
    assert!(
        !format!("{error:?}").contains(secret),
        "Debug retained a canary"
    );
}

#[test]
fn api_ingress_redacts_credentials_from_structured_errors() {
    let body = serde_json::json!({
        "code": CANARY,
        "message": format!("denied: {CANARY}"),
        "details": [{"customer_key_md5": CANARY}],
    });
    let error = Error::from_api_response(&resp(
        403,
        &body.to_string(),
        &[("x-bz-request-id", CANARY)],
    ));
    assert_redacted(&error, CANARY);
    assert_eq!(error.status(), Some(403));
    assert_eq!(error.b2_code(), None);
    assert_eq!(error.request_id(), None);
}

#[test]
fn api_ingress_redacts_header_values_and_named_credentials() {
    for (message, headers) in [
        (
            format!("rejected {CANARY}"),
            vec![("authorization", "Bearer TOKENMARKER_do_not_leak")],
        ),
        (format!("rejected applicationKey={CANARY}"), vec![]),
        (
            format!("rejected applicationKey=[REDACTED]{CANARY}"),
            vec![],
        ),
        (
            format!("rejected \"X-Bz-Server-Side-Encryption-Customer-Key\": \"{CANARY}\""),
            vec![],
        ),
        (
            format!("rejected \"authorizationToken\":\"{CANARY}\""),
            vec![],
        ),
    ] {
        let body = serde_json::json!({"code": "access_denied", "message": message});
        let error = Error::from_api_response(&resp(403, &body.to_string(), &headers));
        assert_redacted(&error, CANARY);
        assert_eq!(error.b2_code(), Some("access_denied"));
    }
}

fn assert_api_message_redacted(message: String, expected: &str) {
    let body = serde_json::json!({"code": "access_denied", "message": message});
    let error = Error::from_api_response(&resp(403, &body.to_string(), &[]));
    assert_redacted(&error, CANARY);
    assert_eq!(error.b2_code(), Some("access_denied"));
    assert_eq!(error.message(), expected);
    assert!(error.to_string().contains("bucket access denied"));
    assert!(format!("{error:?}").contains("bucket access denied"));
}

#[test]
fn api_message_redacts_authorization_token_and_retains_reason() {
    assert_api_message_redacted(
        format!(
            r#"bucket access denied: {{"authorizationToken":"{CANARY}","reason":"scope mismatch"}}"#
        ),
        r#"bucket access denied: {"authorizationToken":"[REDACTED]","reason":"scope mismatch"}"#,
    );
}

#[test]
fn api_message_redacts_escaped_authorization_token_and_retains_reason() {
    assert_api_message_redacted(
        format!(
            r#"bucket access denied: {{\"authorizationToken\":\"{CANARY}\",\"reason\":\"scope mismatch\"}}"#
        ),
        r#"bucket access denied: {\"authorizationToken\":\"[REDACTED]\",\"reason\":\"scope mismatch\"}"#,
    );
}

#[test]
fn api_message_redacts_through_escaped_quotes_inside_a_value() {
    let message = serde_json::json!({
        "authorizationToken": format!(r#"prefix"{CANARY}"#),
        "reason": "scope mismatch",
    })
    .to_string();
    let nested = serde_json::to_string(&message).unwrap();
    assert_api_message_redacted(
        format!("bucket access denied: {nested}"),
        r#"bucket access denied: "{\"authorizationToken\":\"[REDACTED]\",\"reason\":\"scope mismatch\"}""#,
    );
}

#[test]
fn api_message_redacts_unquoted_bearer_credentials() {
    assert_api_message_redacted(
        format!("bucket access denied: Authorization: Bearer {CANARY}; scope mismatch"),
        "bucket access denied: Authorization: [REDACTED]; scope mismatch",
    );
}

#[test]
fn api_message_redacts_composite_credential_fields() {
    assert_api_message_redacted(
        format!("bucket access denied: Cookie: sid=FIRSTMARKER; session={CANARY}"),
        "bucket access denied: Cookie: [REDACTED]",
    );
}

#[test]
fn api_message_redacts_structured_credential_value_and_retains_reason() {
    assert_api_message_redacted(
        format!(
            r#"bucket access denied: {{"applicationKey":[{{"value":"{CANARY}"}}],"reason":"scope mismatch"}}"#
        ),
        r#"bucket access denied: {"applicationKey":[REDACTED],"reason":"scope mismatch"}"#,
    );
}

#[test]
fn api_message_redacts_composite_json_header_and_retains_reason() {
    assert_api_message_redacted(
        format!(r#"bucket access denied: Cookie: {{"sid":"{CANARY}"}}; scope mismatch"#),
        "bucket access denied: Cookie: [REDACTED]; scope mismatch",
    );
}

#[test]
fn api_message_redacts_escaped_structured_value_and_retains_reason() {
    let message = serde_json::json!({
        "applicationKey": [{"value": format!("{{}}{CANARY}")}],
        "reason": "scope mismatch",
    })
    .to_string();
    let nested = serde_json::to_string(&message).unwrap();
    assert_api_message_redacted(
        format!("bucket access denied: {nested}"),
        r#"bucket access denied: "{\"applicationKey\":[REDACTED],\"reason\":\"scope mismatch\"}""#,
    );
}

#[test]
fn api_message_redacts_unquoted_token_scheme_and_retains_reason() {
    assert_api_message_redacted(
        format!("bucket access denied: Authorization: Token {CANARY}; scope mismatch"),
        "bucket access denied: Authorization: [REDACTED]; scope mismatch",
    );
}

#[test]
fn api_message_redacts_multi_parameter_authorization() {
    assert_api_message_redacted(
        format!(
            r#"bucket access denied: Authorization: Digest username="fixture", response="{CANARY}""#
        ),
        "bucket access denied: Authorization: [REDACTED]",
    );
}

#[test]
fn api_message_retains_benign_reason_and_b2_code() {
    let reason = r#"bucket access denied: {\"reason\":\"scope mismatch\"}"#;
    let body = serde_json::json!({"code": "access_denied", "message": reason});
    let error = Error::from_api_response(&resp(403, &body.to_string(), &[]));
    assert_eq!(error.b2_code(), Some("access_denied"));
    assert_eq!(error.message(), reason);
    assert_eq!(
        error.to_string(),
        format!("B2 API error (HTTP 403 access_denied): {reason}")
    );
}

#[test]
fn api_ingress_preserves_safe_structured_diagnostics_on_one_line() {
    let error = Error::from_api_response(&resp(
        400,
        r#"{"code":"bad_request","message":"bad request\r\ntry again"}"#,
        &[("x-bz-request-id", "request-123"), ("retry-after", "3")],
    ));
    assert_eq!(error.status(), Some(400));
    assert_eq!(error.b2_code(), Some("bad_request"));
    assert_eq!(error.request_id(), Some("request-123"));
    assert_eq!(error.retry_after(), Some(Duration::from_secs(3)));
    assert_eq!(error.message(), "bad requesttry again");
}

#[tokio::test(start_paused = true)]
async fn custom_transport_does_not_expose_opaque_auth_diagnostics() {
    use crate::transport::{BoxFuture, HttpTransport, TransportError};

    #[derive(Debug)]
    struct CustomTransport(TransportError);

    impl HttpTransport for CustomTransport {
        fn execute(
            &self,
            _: http::Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async { Err(self.0.clone()) })
        }
    }

    for diagnostic in [
        CANARY.to_owned(),
        format!("Bearer {CANARY}"),
        format!("Basic {CANARY}"),
    ] {
        for (error, kind) in [
            (TransportError::new(&diagnostic), ErrorKind::Transport),
            (
                TransportError::outcome_unknown(&diagnostic),
                ErrorKind::Timeout,
            ),
        ] {
            let error = crate::Client::new(
                "test-id",
                "test-key",
                crate::ClientOptions::new()
                    .with_transport(std::sync::Arc::new(CustomTransport(error))),
            )
            .await
            .unwrap_err();
            assert_eq!(error.kind(), kind);
            assert_redacted(&error, CANARY);
            assert!(std::error::Error::source(&error).is_none());
        }
    }
}

#[cfg(feature = "reqwest-backend")]
#[tokio::test]
async fn built_in_transport_keeps_its_redacted_host_diagnostic() {
    use crate::transport::{HttpTransport, ReqwestTransport, TransportError, host::HostPolicy};

    let transport = ReqwestTransport::new(HostPolicy::Strict).unwrap();
    let request = http::Request::get(format!("https://example.invalid/path?token={CANARY}"))
        .body(Bytes::new())
        .unwrap();
    let error = Error::from(transport.execute(request).await.unwrap_err());
    assert_eq!(error.kind(), ErrorKind::Transport);
    assert!(error.message().contains("example.invalid/path"));
    assert_redacted(&error, CANARY);
    let source = std::error::Error::source(&error)
        .unwrap()
        .downcast_ref::<TransportError>()
        .unwrap();
    assert!(source.to_string().contains("example.invalid/path"));
    assert!(!format!("{source:?} {source}").contains(CANARY));
}

#[derive(Debug)]
struct CallerIoCause(&'static str);

impl std::fmt::Display for CallerIoCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for CallerIoCause {}

#[test]
fn upload_stream_keeps_caller_io_source_without_printing_it() {
    let error = Error::stream_io("reading upload body failed")
        .with_source(Box::new(std::io::Error::other(CallerIoCause(CANARY))));
    assert_caller_io_source(std::error::Error::source(&error).unwrap());
    assert_redacted(&error, CANARY);
}

fn assert_caller_io_source(source: &(dyn std::error::Error + 'static)) {
    let cause = source
        .downcast_ref::<std::io::Error>()
        .unwrap()
        .get_ref()
        .and_then(|error| error.downcast_ref::<CallerIoCause>())
        .expect("the original typed caller error must be retained");
    assert_eq!(cause.0, CANARY);
}

#[tokio::test]
async fn session_store_keeps_caller_io_source_without_printing_it() {
    use crate::auth::{SessionStore, SessionStoreError, StoredSession};
    use crate::transport::{BoxFuture, HttpTransport, TransportError};

    #[derive(Debug)]
    struct FailingStore;
    impl SessionStore for FailingStore {
        fn load(&self, _: &str) -> Result<Option<StoredSession>, SessionStoreError> {
            Err(std::io::Error::other(CallerIoCause(CANARY)).into())
        }
        fn save(&self, _: &StoredSession) -> Result<(), SessionStoreError> {
            unreachable!("loading the session failed")
        }
        fn clear(&self, _: &str) -> Result<(), SessionStoreError> {
            unreachable!("loading the session failed")
        }
    }

    #[derive(Debug)]
    struct NoRequest;
    impl HttpTransport for NoRequest {
        fn execute(
            &self,
            _: http::Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            unreachable!("loading the session failed")
        }
    }
    let error = crate::Client::new(
        "test-id",
        "test-key",
        crate::ClientOptions::new()
            .with_transport(std::sync::Arc::new(NoRequest))
            .with_session_store(std::sync::Arc::new(FailingStore)),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::SessionStore);
    let store = std::error::Error::source(&error)
        .unwrap()
        .downcast_ref::<SessionStoreError>()
        .unwrap();
    assert_caller_io_source(std::error::Error::source(store).unwrap());
    assert_redacted(&error, CANARY);
}

#[test]
fn safe_session_detail_is_retained_and_foundation_diagnostics_are_redacted() {
    use crate::auth::SessionStoreError;

    let store =
        Error::new(ErrorKind::SessionStore, "session persistence failed").with_source(Box::new(
            SessionStoreError::Invalid("unsupported cache version".into()),
        ));
    assert!(matches!(
        std::error::Error::source(&store).unwrap().downcast_ref::<SessionStoreError>(),
        Some(SessionStoreError::Invalid(detail)) if detail == "unsupported cache version"
    ));

    let message = format!("customerKey={CANARY}");
    let core = Error::serialization(message);
    assert_eq!(core.kind(), ErrorKind::Serialization);
    assert_redacted(&core, CANARY);
}

#[test]
fn r4_secret_canary_over_every_error_kind() {
    use crate::transport::TransportError;

    fn next(kind: ErrorKind) -> Option<ErrorKind> {
        match kind {
            ErrorKind::Api => Some(ErrorKind::Transport),
            ErrorKind::Transport => Some(ErrorKind::Timeout),
            ErrorKind::Timeout => Some(ErrorKind::RefreshStalled),
            ErrorKind::RefreshStalled => Some(ErrorKind::ChecksumMismatch),
            ErrorKind::ChecksumMismatch => Some(ErrorKind::InvalidUrlHost),
            ErrorKind::InvalidUrlHost => Some(ErrorKind::InvalidConfig),
            ErrorKind::InvalidConfig => Some(ErrorKind::SessionStore),
            ErrorKind::SessionStore => Some(ErrorKind::ReplicationUnreadable),
            ErrorKind::ReplicationUnreadable => Some(ErrorKind::ReplicationPartial),
            ErrorKind::ReplicationPartial => Some(ErrorKind::ObjectLockUnreadable),
            ErrorKind::ObjectLockUnreadable => Some(ErrorKind::Serialization),
            ErrorKind::Serialization => Some(ErrorKind::StreamIo),
            ErrorKind::StreamIo => Some(ErrorKind::NonReplayableUpload),
            ErrorKind::NonReplayableUpload => Some(ErrorKind::Unsupported),
            ErrorKind::Unsupported => Some(ErrorKind::Cancelled),
            ErrorKind::Cancelled => Some(ErrorKind::PartialFailure),
            ErrorKind::PartialFailure => None,
        }
    }

    let diagnostic = || format!("authorizationToken={CANARY}\r\n");
    let upstream = || Error::from_api_response(&resp(502, CANARY, &[]));
    let ingress_error = |kind| match kind {
        ErrorKind::Api => Some(upstream()),
        ErrorKind::Transport => Some(TransportError::new(CANARY).into()),
        ErrorKind::Timeout => Some(TransportError::outcome_unknown(CANARY).into()),
        ErrorKind::RefreshStalled => Some(Error::new(ErrorKind::RefreshStalled, diagnostic())),
        #[cfg(feature = "unstable-data-plane")]
        ErrorKind::ChecksumMismatch => Some(Error::from_upload_response(
            &resp(
                400,
                r#"{"code":"bad_request","message":"SHA-1 did not match"}"#,
                &[("x-bz-request-id", CANARY)],
            ),
            &[CANARY],
            None,
            true,
        )),
        #[cfg(not(feature = "unstable-data-plane"))]
        ErrorKind::ChecksumMismatch => None, // No upload response path in this build.
        ErrorKind::InvalidUrlHost => Some(Error::invalid_url_host(diagnostic())),
        ErrorKind::InvalidConfig => Some(Error::invalid_config(diagnostic())),
        ErrorKind::SessionStore => Some(
            Error::new(ErrorKind::SessionStore, "session persistence failed").with_source(
                Box::new(crate::auth::SessionStoreError::Invalid(CANARY.into())),
            ),
        ),
        ErrorKind::ReplicationUnreadable => Some(
            Error::new(
                ErrorKind::ReplicationUnreadable,
                "cannot safely read existing bucket replication settings",
            )
            .with_source(Box::new(upstream())),
        ),
        ErrorKind::ReplicationPartial => Some(
            Error::new(
                ErrorKind::ReplicationPartial,
                "replication configuration update partially applied",
            )
            .with_source(Box::new(upstream())),
        ),
        ErrorKind::ObjectLockUnreadable => Some(
            Error::new(
                ErrorKind::ObjectLockUnreadable,
                "cannot safely read bucket Object Lock settings",
            )
            .with_source(Box::new(upstream())),
        ),
        ErrorKind::Serialization => Some(Error::serialization(format!(
            "parsing response: {}",
            diagnostic()
        ))),
        ErrorKind::StreamIo => Some(
            Error::stream_io("reading upload body failed")
                .with_source(Box::new(std::io::Error::other(CallerIoCause(CANARY)))),
        ),
        #[cfg(feature = "unstable-data-plane")]
        ErrorKind::NonReplayableUpload => Some(Error::non_replayable_upload(upstream())),
        #[cfg(not(feature = "unstable-data-plane"))]
        ErrorKind::NonReplayableUpload => None, // No upload wrapper in this build.
        ErrorKind::Unsupported => Some(Error::new(ErrorKind::Unsupported, diagnostic())),
        #[cfg(feature = "unstable-data-plane")]
        ErrorKind::Cancelled => Some(
            Error::new(ErrorKind::Cancelled, "sync cancelled")
                .with_orphaned_upload(&crate::types::FileId::new(diagnostic()).unwrap()),
        ),
        #[cfg(not(feature = "unstable-data-plane"))]
        ErrorKind::Cancelled => None, // No upload cancellation path in this build.
        ErrorKind::PartialFailure => Some(Error::new(ErrorKind::PartialFailure, diagnostic())),
    };
    let mut kind = Some(ErrorKind::Api);
    while let Some(current) = kind {
        if let Some(error) = ingress_error(current) {
            assert_eq!(error.kind(), current);
            assert_redacted(&error, CANARY);
        }
        kind = next(current);
    }
}

#[tokio::test]
async fn malformed_authorize_response_omits_the_rejected_value() {
    use crate::transport::{BoxFuture, HttpTransport, TransportError};

    #[derive(Debug)]
    struct MalformedAuthorize;
    impl HttpTransport for MalformedAuthorize {
        fn execute(
            &self,
            request: http::Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            assert!(request.uri().path().ends_with("b2_authorize_account"));
            let mut body: serde_json::Value = serde_json::from_str(include_str!(
                "transport/fixtures/authorize_account_master.json"
            ))
            .unwrap();
            body["apiInfo"]["storageApi"]["recommendedPartSize"] = serde_json::json!(CANARY);
            Box::pin(async move { Ok(Response::new(Bytes::from(body.to_string()))) })
        }
    }

    let error = crate::Client::new(
        "test-id",
        "test-key",
        crate::ClientOptions::new().with_transport(std::sync::Arc::new(MalformedAuthorize)),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Serialization);
    assert!(error.message().contains("parsing authorize response"));
    assert_redacted(&error, CANARY);
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn range_error_sanitizes_sdk_text_without_printing_the_typed_source() {
    let error = crate::files::download::range_error(5, &format!("customerKey={CANARY}"));
    assert_redacted(&error, CANARY);
    let source = std::error::Error::source(&error).unwrap();
    assert!(
        source
            .downcast_ref::<crate::files::download::InvalidRangeResponse>()
            .is_some()
    );
    assert!(source.to_string().contains(CANARY));
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn upload_and_download_ingress_redact_request_credentials() {
    let body = serde_json::json!({"code": CANARY, "message": CANARY});
    let response = resp(403, &body.to_string(), &[("x-bz-request-id", CANARY)]);
    let upload = Error::from_upload_response(&response, &[CANARY], None, true);
    let download = Error::from_download_response(
        &response,
        &format!("/download?fileId={CANARY}"),
        None,
        false,
    );
    let copy = Error::from_api_response(&response).redact_sse_response(
        resp(
            200,
            "",
            &[("x-bz-server-side-encryption-customer-key", CANARY)],
        )
        .headers(),
    );
    for error in [upload, download, copy] {
        assert_redacted(&error, CANARY);
        assert_eq!(error.status(), Some(403));
    }
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn download_sse_hint_requires_an_access_denied_403() {
    for (code, expected_hint) in [("access_denied", true), ("unauthorized", false)] {
        let body = serde_json::json!({"code": code, "message": "download rejected"});
        let response = resp(403, &body.to_string(), &[]);
        let error = Error::from_download_response(&response, "/download", None, true);
        assert_eq!(
            error.message().contains("supply the key"),
            expected_hint,
            "{code}"
        );
    }
}

#[test]
fn quoted_credential_ending_in_backslash_preserves_following_diagnostic() {
    let diagnostic = r#"token="synthetic\\"; permission denied"#;
    assert_eq!(
        super::redact_response_message(diagnostic, &[]),
        r#"token="[REDACTED]"; permission denied"#
    );
}

#[test]
fn escaped_credential_container_preserves_following_diagnostic() {
    for (container, layers) in [(r#"{"":""}"#, 1), (r#"{"\\":"\\"}"#, 2)] {
        let mut escaped = container.to_owned();
        for _ in 0..layers {
            let json_string = serde_json::to_string(&escaped).unwrap();
            escaped = json_string[1..json_string.len() - 1].to_owned();
        }
        assert_eq!(
            super::redact_response_message(&format!("token={escaped}; permission denied"), &[]),
            "token=[REDACTED]; permission denied"
        );
    }
}

#[test]
fn escaped_credential_container_rejects_inconsistent_quote_escaping() {
    let malformed = r#"{\"key\": "synthetic\"}; permission denied"#;
    assert_eq!(super::escaped_container_end(malformed), None);
}

#[test]
fn authorization_followed_by_a_separator_preserves_the_diagnostic() {
    assert_eq!(
        super::redact_response_message("Authorization=Custom, permission denied", &[]),
        "Authorization=[REDACTED], permission denied"
    );
}

#[test]
fn credential_equality_compares_values() {
    use super::Credential;
    use zeroize::Zeroizing;

    let credential = |value: &str| Credential(Zeroizing::new(value.to_owned()));
    assert!(credential("synthetic-token-A") == credential("synthetic-token-A"));
    assert!(credential("synthetic-token-A") != credential("synthetic-token-B"));
}

#[test]
fn credential_hash_includes_the_value() {
    use super::Credential;
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    use zeroize::Zeroizing;

    let credential = |value: &str| Credential(Zeroizing::new(value.to_owned()));
    let hasher = BuildHasherDefault::<DefaultHasher>::default();
    let first = hasher.hash_one(credential("synthetic-token-A"));
    assert_eq!(first, hasher.hash_one(credential("synthetic-token-A")));
    assert_ne!(first, hasher.hash_one(credential("synthetic-token-B")));
}

#[test]
fn repeated_credentials_are_deduplicated_before_redaction() {
    let mut credentials = std::collections::HashSet::new();
    // This directly checks storage before searching, independent of timing and allocator behavior.
    for _ in 0..10_000 {
        super::add_credential("abc", &mut credentials);
        super::add_credential("bcX", &mut credentials);
        super::add_credential("", &mut credentials);
    }
    assert_eq!(credentials.len(), 2);
    let credentials: Vec<_> = credentials.into_iter().map(|value| value.0).collect();
    let text = "abcX!".repeat(10_000);
    assert_eq!(
        super::redact_response_message(&text, &credentials),
        "[REDACTED]!".repeat(10_000)
    );
}

#[test]
fn repeated_overlapping_credential_output_is_preserved() {
    let credentials = vec![
        zeroize::Zeroizing::new("abc".to_owned()),
        zeroize::Zeroizing::new("bcX".to_owned()),
    ];
    assert_eq!(
        super::redact_response_message("abcX!abcX", &credentials),
        "[REDACTED]![REDACTED]"
    );
}

#[test]
fn empty_credential_value_preserves_existing_output() {
    assert_eq!(
        super::redact_response_message("token=", &[]),
        "token=[REDACTED]"
    );
}

#[test]
fn adjacent_credential_matches_stay_separate() {
    // Two back-to-back secrets share a boundary but are distinct matches. The interior
    // mask must exclude each range's first byte so the shared boundary is not treated
    // as interior, keeping the two [REDACTED] markers from merging into one.
    let credentials = vec![
        zeroize::Zeroizing::new("abc".to_owned()),
        zeroize::Zeroizing::new("def".to_owned()),
    ];
    assert_eq!(
        super::redact_response_message("abcdef", &credentials),
        "[REDACTED][REDACTED]"
    );
}

#[test]
fn separator_swallowed_by_a_quoted_value_is_not_redacted_again() {
    // The quoted authorization value already covers the nested `token=`, so the overlap
    // guard must skip that swallowed separator. Processing it again would emit a spurious
    // trailing marker after the closing quote.
    assert_eq!(
        super::redact_response_message(r#"token="a token=""#, &[]),
        r#"token="[REDACTED]""#
    );
}

#[test]
fn empty_credential_value_mid_message_is_redacted() {
    // An empty value in the middle of a message marks a zero-width position. The emitter must
    // honor that empty marker where it is not interior to a covered range, or the credential
    // name is left with nothing redacted after it.
    assert_eq!(
        super::redact_response_message("token=,reason", &[]),
        "token=[REDACTED],reason"
    );
}

#[test]
fn redaction_bitset_uses_one_word_per_64_bits() {
    for len in [0_usize, 1, 63, 64, 65, 129] {
        let mut bits = super::RedactionBits::new(len);
        assert_eq!(bits.words.len(), len.div_ceil(64));
        for index in 0..len {
            assert!(!bits.get(index));
        }
        if len > 0 {
            bits.set_range(0..len);
            for index in 0..len {
                assert!(bits.get(index));
            }
        }
    }
    let mut bits = super::RedactionBits::new(130);
    bits.set_range(63..66);
    assert!(!bits.get(62));
    assert!(bits.get(63) && bits.get(64) && bits.get(65));
    assert!(!bits.get(66));
    for _ in 0..10_000 {
        bits.set_range(63..66);
    }
    assert_eq!(bits.words.len(), 130_usize.div_ceil(64));
}

#[test]
fn api_error_redacts_secret_wire_fields() {
    for name in [
        "hmacSha256SigningSecret",
        "applicationKey",
        "authorizationToken",
        "x-bz-server-side-encryption-customer-key",
        "x-bz-server-side-encryption-customer-key-md5",
    ] {
        let body = serde_json::json!({
            "code": "access_denied",
            "message": format!("request rejected: {CANARY}"),
            "details": {name: CANARY},
        });
        let error = Error::from_api_response(&resp(403, &body.to_string(), &[]));
        assert!(!error.to_string().contains(CANARY), "Display leaked {name}");
        assert!(
            !format!("{error:?}").contains(CANARY),
            "Debug leaked {name}"
        );
        assert_eq!(error.b2_code(), Some("access_denied"));
    }
}

#[test]
fn api_error_preserves_ordinary_signing_suffix() {
    let body = serde_json::json!({
        "code": "bad_request",
        "message": "designingSecret=blue",
    });
    let error = Error::from_api_response(&resp(400, &body.to_string(), &[]));
    assert_eq!(error.message(), "designingSecret=blue");
    assert_eq!(error.b2_code(), Some("bad_request"));
}

#[test]
fn exhausted_authorize_preserves_retry_after_and_redacts_credentials() {
    let mut response = http::Response::builder()
        .status(503)
        .header("retry-after", "17")
        .header("x-bz-request-id", "echo-app-key-marker")
        .body(bytes::Bytes::from_static(
            br#"{"code":"service_unavailable","message":"echo app-key-marker"}"#,
        ))
        .unwrap();
    let error =
        Error::from_authorize_response(&mut response, &http::HeaderMap::new(), "app-key-marker")
            .shared_refresh_failure();
    assert_eq!(error.status(), Some(503));
    assert_eq!(error.b2_code(), Some("service_unavailable"));
    assert_eq!(
        error.retry_after(),
        Some(std::time::Duration::from_secs(17))
    );
    assert_eq!(error.request_id(), None);
    assert!(!format!("{error} {error:?}").contains("app-key-marker"));
}

mod migrated_public_shape_tests {
    //! External-crate error-surface tests (`foundation/errors-retries` R1).
    //!
    //! These run in a downstream crate (`b2_sdk::…`) so they prove the public shape: a one-pointer-wide
    //! `Error`, `Send + Sync + 'static`, and a `#[non_exhaustive]` `ErrorKind` whose `match` must carry a
    //! wildcard arm. The classification accessors (R2–R4) are exercised in-crate.

    use b2_sdk::transport::host::{self, HostPolicy};
    use b2_sdk::{Error, ErrorKind};

    #[test]
    fn r1_error_is_at_most_one_pointer_wide() {
        assert!(
            std::mem::size_of::<Error>() <= 16,
            "Error must be <= 16 bytes (a boxed inner); got {}",
            std::mem::size_of::<Error>()
        );
    }

    #[test]
    fn r1_error_is_send_sync_static() {
        fn assert_send_sync_static<T: Send + Sync + 'static>() {}
        assert_send_sync_static::<Error>();
    }

    #[test]
    fn r1_error_kind_match_from_downstream_needs_wildcard() {
        // A public call that yields an Error without a network or credentials.
        let err: Error =
            host::validate("http://look-alike.example", HostPolicy::Strict).unwrap_err();

        // Because ErrorKind is #[non_exhaustive], a downstream match without this wildcard arm would not
        // compile — that is exactly what R1 pins.
        let label = match err.kind() {
            ErrorKind::Api => "api",
            ErrorKind::Transport => "transport",
            ErrorKind::Timeout => "timeout",
            ErrorKind::ChecksumMismatch => "checksum",
            ErrorKind::InvalidUrlHost => "host",
            ErrorKind::InvalidConfig => "config",
            ErrorKind::Serialization => "serialization",
            ErrorKind::StreamIo => "stream",
            _ => "a-future-kind",
        };

        assert_eq!(label, "host");
        assert_eq!(err.kind(), ErrorKind::InvalidUrlHost);
        assert!(!err.is_retryable(), "an invalid host is permanent");
    }
}
