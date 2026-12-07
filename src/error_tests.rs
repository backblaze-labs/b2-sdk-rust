//! Error classification tests (`foundation/errors-retries` R2, R4).
//!
//! These are in-crate so they can reach the `pub(crate)` constructors and `from_api_response`. R1
//! (size, `Send + Sync`, external-crate `match`) lives in `tests/errors.rs`; R3's re-auth column
//! lives in `src/client_tests.rs` next to `should_reauth`.

use super::{Error, ErrorKind};
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Response, StatusCode};
use std::collections::HashSet;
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

#[test]
fn r4_from_transport_error_keeps_source_without_reqwest_in_api() {
    // The public surface exposes only crate::Error; the cause chain is still walkable.
    let te = crate::transport::TransportError::new("connection reset");
    let e: Error = te.into();
    assert_eq!(e.kind(), ErrorKind::Transport);
    assert!(std::error::Error::source(&e).is_some());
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

#[test]
fn r4_secret_canary_over_every_error_kind() {
    use crate::transport::TransportError;

    fn ingress_error(kind: ErrorKind) -> Option<Error> {
        match kind {
            ErrorKind::Api => Some(Error::from_api_response(&resp(502, CANARY, &[]))),
            ErrorKind::Transport => Some(TransportError::new(CANARY).into()),
            ErrorKind::Timeout => Some(TransportError::outcome_unknown(CANARY).into()),
            // These kinds use SDK messages, typed local inputs, or wrap already classified errors.
            ErrorKind::ChecksumMismatch
            | ErrorKind::InvalidUrlHost
            | ErrorKind::InvalidConfig
            | ErrorKind::SessionStore
            | ErrorKind::ReplicationUnreadable
            | ErrorKind::ReplicationPartial
            | ErrorKind::ObjectLockUnreadable
            | ErrorKind::Serialization
            | ErrorKind::StreamIo
            | ErrorKind::NonReplayableUpload
            | ErrorKind::Unsupported
            | ErrorKind::Cancelled
            | ErrorKind::PartialFailure => None,
        }
    }

    let kinds = [
        ErrorKind::Api,
        ErrorKind::Transport,
        ErrorKind::Timeout,
        ErrorKind::ChecksumMismatch,
        ErrorKind::InvalidUrlHost,
        ErrorKind::InvalidConfig,
        ErrorKind::SessionStore,
        ErrorKind::ReplicationUnreadable,
        ErrorKind::ReplicationPartial,
        ErrorKind::ObjectLockUnreadable,
        ErrorKind::Serialization,
        ErrorKind::StreamIo,
        ErrorKind::NonReplayableUpload,
        ErrorKind::Unsupported,
        ErrorKind::Cancelled,
        ErrorKind::PartialFailure,
    ];
    assert_eq!(
        kinds.into_iter().collect::<HashSet<_>>().len(),
        ErrorKind::PartialFailure as usize + 1
    );
    for kind in kinds {
        if let Some(error) = ingress_error(kind) {
            assert_eq!(error.kind(), kind);
            assert_redacted(&error, CANARY);
        }
    }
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
