//! `User-Agent` construction and caller-suffix validation (R7).
//!
//! The SDK sends `b2-sdk/<version> (rust/<rustc>; <os>/<arch>)` (the token and append order follow
//! the Core SDKs page §9, a deliberate difference from blazer's `blazer/<version>`). A caller may
//! append a suffix after it; a suffix with CR/LF or any other invalid HTTP header byte is rejected
//! with [`crate::ErrorKind::InvalidConfig`] rather than silently truncated.

use crate::error::Error;

/// The base `User-Agent`, without any caller suffix.
pub fn base() -> String {
    format!(
        "b2-sdk/{} (rust/{}; {}/{})",
        env!("CARGO_PKG_VERSION"),
        env!("B2_RUSTC_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

/// Builds the full `User-Agent`, appending `suffix` after a space when present.
///
/// Returns [`crate::ErrorKind::InvalidConfig`] when `suffix` contains a control byte (CR/LF included) or any
/// other byte not valid in an HTTP header value.
pub fn build(suffix: Option<&str>) -> Result<String, Error> {
    let base = base();
    let Some(suffix) = suffix else {
        return Ok(base);
    };
    if suffix.is_empty() {
        return Ok(base);
    }
    // Reject control characters (CR/LF among them) and DEL; HeaderValue would also refuse these, but
    // doing it here yields a clear `InvalidConfig` instead of a transport-level failure.
    if suffix.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(Error::invalid_config(
            "User-Agent suffix must not contain control characters",
        ));
    }
    if http::HeaderValue::from_str(&format!("{base} {suffix}")).is_err() {
        return Err(Error::invalid_config(
            "User-Agent suffix is not a valid HTTP header value",
        ));
    }
    Ok(format!("{base} {suffix}"))
}

#[cfg(test)]
mod tests {
    use super::{base, build};

    #[test]
    fn base_has_expected_shape() {
        let ua = base();
        assert!(ua.starts_with(&format!("b2-sdk/{} (rust/", env!("CARGO_PKG_VERSION"))));
        assert!(ua.contains(&format!(
            "; {}/{})",
            std::env::consts::OS,
            std::env::consts::ARCH
        )));
    }

    #[test]
    fn appends_valid_suffix() {
        let ua = build(Some("myapp/2.1")).unwrap();
        assert!(ua.ends_with(" myapp/2.1"));
        assert!(ua.starts_with("b2-sdk/"));
    }

    #[test]
    fn rejects_crlf_suffix() {
        let err = build(Some("app/1.0\r\nX-Evil: 1")).unwrap_err();
        assert_eq!(err.kind(), crate::error::ErrorKind::InvalidConfig);
    }

    #[test]
    fn empty_or_absent_suffix_is_base() {
        assert_eq!(build(None).unwrap(), base());
        assert_eq!(build(Some("")).unwrap(), base());
    }
}
