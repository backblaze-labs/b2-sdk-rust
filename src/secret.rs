//! A redacting wrapper for secret values (R5).
//!
//! A [`Secret`] holds a value that must never reach a log, an error string, a `Debug`/`Display`
//! rendering or a serialized document. It deliberately does not implement `Serialize`, and its
//! `Debug`/`Display` print a fixed `<redacted>` placeholder. The inner value is reached only through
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
        f.write_str("Secret(<redacted>)")
    }
}

impl<T> fmt::Display for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl<T> From<T> for Secret<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

#[cfg(test)]
mod tests {
    use super::Secret;

    #[test]
    fn debug_and_display_redact() {
        let s = Secret::new("hunter2".to_string());
        assert_eq!(format!("{s:?}"), "Secret(<redacted>)");
        assert_eq!(format!("{s}"), "<redacted>");
        assert!(!format!("{s:?} {s}").contains("hunter2"));
    }

    #[test]
    fn expose_returns_inner() {
        let s = Secret::new(42);
        assert_eq!(*s.expose(), 42);
    }
}
