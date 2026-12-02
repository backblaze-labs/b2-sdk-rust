//! A redacting wrapper for secret values (R5).
//!
//! A [`Secret`] holds a value that must never reach a log, an error string, a `Debug`/`Display`
//! rendering or a serialized document. It deliberately does not implement `Serialize`, and its
//! `Debug`/`Display` print a fixed `[REDACTED]` placeholder. The inner value is reached only through
//! [`Secret::expose`], which names the one place a secret is used on purpose.

use std::fmt;

/// A value kept out of logs, errors and `Debug` output. See the module docs.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret<T>(T);

impl<T> Secret<T> {
    /// Wraps `value` so it is redacted everywhere except [`Secret::expose`].
    pub fn new(value: T) -> Self {
        Self(value)
    }

    /// Returns the wrapped secret. Every call site is a deliberate, auditable use of the secret.
    pub fn expose(&self) -> &T {
        &self.0
    }
}

impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([REDACTED])")
    }
}

impl<T> fmt::Display for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl<T> From<T> for Secret<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

/// Preserve endpoint diagnostics while hiding bearer credentials in signed URL queries.
pub(crate) fn redact_url(value: &str) -> std::borrow::Cow<'_, str> {
    let Some((base, query)) = value.split_once('?') else {
        return std::borrow::Cow::Borrowed(value);
    };
    let (query, fragment) = query.split_once('#').unwrap_or((query, ""));
    let mut changed = false;
    let query = query
        .split('&')
        .map(|parameter| {
            let (name, _) = parameter.split_once('=').unwrap_or((parameter, ""));
            let decoded = crate::codec::decode_info(name).unwrap_or_else(|_| name.to_owned());
            if decoded.eq_ignore_ascii_case("authorization")
                || decoded.eq_ignore_ascii_case("token")
            {
                changed = true;
                format!("{name}=[REDACTED]")
            } else {
                parameter.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("&");
    if !changed {
        return std::borrow::Cow::Borrowed(value);
    }
    let suffix = if fragment.is_empty() {
        String::new()
    } else {
        format!("#{fragment}")
    };
    std::borrow::Cow::Owned(format!("{base}?{query}{suffix}"))
}

#[cfg(test)]
mod tests {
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
            let url = format!(
                "https://example.test/path?part=2&{name}=secret-canary&token=second-canary"
            );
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
}
