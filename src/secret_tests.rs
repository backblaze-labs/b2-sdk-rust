use super::Secret;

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
