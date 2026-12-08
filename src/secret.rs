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

pub(crate) enum CredentialField {
    Authorization,
    Scalar,
    Composite,
}

/// Matches credential names in query parameters, JSON, diagnostic text, and headers.
pub(crate) fn credential_field(name: &str) -> Option<CredentialField> {
    let name: String = name
        .bytes()
        .filter(|byte| !matches!(byte, b'-' | b'_'))
        .map(|byte| byte.to_ascii_lowercase() as char)
        .collect();
    let name = name.strip_prefix("xbz").unwrap_or(&name);
    if matches!(name, "authorization" | "proxyauthorization") {
        return Some(CredentialField::Authorization);
    }
    if matches!(
        name,
        "cookie" | "setcookie" | "wwwauthenticate" | "proxyauthenticate"
    ) {
        return Some(CredentialField::Composite);
    }
    (matches!(
        name,
        "authorizationtoken"
            | "authtoken"
            | "accesstoken"
            | "refreshtoken"
            | "token"
            | "applicationkey"
            | "masterkey"
            | "secret"
            | "secretaccesskey"
            | "clientsecret"
            | "signingsecret"
            | "customerkey"
            | "customerkeymd5"
            | "xamzsecuritytoken"
            | "xamzsignature"
            | "signature"
    ) || name.ends_with("signingsecret")
        || name.ends_with("serversideencryptioncustomerkey")
        || name.ends_with("serversideencryptioncustomerkeymd5"))
    .then_some(CredentialField::Scalar)
}

/// Preserve endpoint diagnostics while hiding credentials in URL userinfo and query parameters.
pub(crate) fn redact_url(value: &str) -> std::borrow::Cow<'_, str> {
    let authority_start = value
        .find("://")
        .map_or(usize::from(value.starts_with("//")) * 2, |index| index + 3);
    let authority_end = value[authority_start..]
        .find(['/', '?', '#'])
        .map_or(value.len(), |index| authority_start + index);
    let authority = &value[authority_start..authority_end];
    let safe = match authority.rfind('@') {
        Some(index) => std::borrow::Cow::Owned(format!(
            "{}[REDACTED]@{}",
            &value[..authority_start],
            &value[authority_start + index + 1..]
        )),
        // A delimiter in malformed userinfo can appear to end the authority before its `@`.
        // The spelling is ambiguous, so omit it rather than guessing which bytes are a password.
        None if authority.contains(':') && value[authority_end..].contains('@') => {
            return std::borrow::Cow::Owned("[REDACTED]".into());
        }
        None => std::borrow::Cow::Borrowed(value),
    };
    let Some((base, query)) = safe.split_once('?') else {
        return safe;
    };
    let (query, fragment) = query.split_once('#').unwrap_or((query, ""));
    let mut changed = false;
    let query = query
        .split('&')
        .map(|parameter| {
            let (name, _) = parameter.split_once('=').unwrap_or((parameter, ""));
            let decoded = crate::codec::decode_info(name).unwrap_or_else(|_| name.to_owned());
            if credential_field(&decoded).is_some() {
                changed = true;
                format!("{name}=[REDACTED]")
            } else {
                parameter.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("&");
    if !changed {
        return safe;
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
