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
