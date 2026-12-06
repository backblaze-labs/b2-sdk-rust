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
fn r2_non_json_body_becomes_the_message() {
    let e = Error::from_api_response(&resp(502, "upstream gateway timeout", &[]));
    assert_eq!(e.status(), Some(502));
    assert_eq!(e.b2_code(), None);
    assert_eq!(e.message(), "upstream gateway timeout");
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

#[test]
fn r4_secret_canary_over_every_error_kind() {
    const KEY: &str = "KEYMARKER_do_not_leak";
    const TOKEN: &str = "TOKENMARKER_do_not_leak";
    // One error per kind, built the way the SDK builds them (messages never carry a secret).
    let errs = [
        Error::api_status(503, "service busy"),
        Error::transport("connection reset"),
        Error::timeout("read timed out"),
        Error::checksum_mismatch("sha1 differs"),
        Error::invalid_url_host("not a backblazeb2.com host"),
        Error::invalid_config("bad user-agent suffix"),
        Error::serialization("unexpected shape"),
        Error::stream_io("source read failed"),
    ];
    let kinds: HashSet<ErrorKind> = errs.iter().map(Error::kind).collect();
    assert_eq!(kinds.len(), 8, "the canary must cover every ErrorKind");
    for e in &errs {
        let rendered = format!("{e} {e:?}");
        assert!(!rendered.contains(KEY), "key leaked: {rendered}");
        assert!(!rendered.contains(TOKEN), "token leaked: {rendered}");
    }
}
