//! The cached authorization session (R3).
//!
//! An [`AuthSession`] holds everything an authorized request needs: the token, the validated API and
//! download endpoints, the part sizes and the key's `allowed` scope. It is shared across cloned
//! `Client` handles behind an `Arc`. The token is wrapped in a [`Secret`] so it never reaches a log,
//! an error or `Debug` output (R5); it is reached only through [`AuthSession::token`].

use crate::secret::Secret;
use crate::types::AccountId;
use crate::types::B2TimestampMillis;
use crate::types::auth::Allowed;

/// An authorized B2 session: the token plus the endpoints and limits from `b2_authorize_account`.
/// `Debug` redacts the token and query credentials in signed endpoint URLs; explicit field access retains the endpoints.
#[derive(Clone)]
pub struct AuthSession {
    /// The authorized account ID.
    pub account_id: AccountId,
    /// The authorization token, redacted everywhere except [`AuthSession::token`].
    authorization_token: Secret<String>,
    /// Validated base URL for API calls.
    pub api_url: String,
    /// Validated base URL for downloads.
    pub download_url: String,
    /// S3-compatible endpoint (stored for completeness; this module makes no S3 calls).
    pub s3_api_url: String,
    /// Recommended large-file part size in bytes.
    pub recommended_part_size: u64,
    /// Smallest allowed part size in bytes.
    pub absolute_minimum_part_size: u64,
    /// The key's scope (allowed buckets, capabilities and name prefix).
    pub allowed: Allowed,
    /// Key expiry, if any.
    pub application_key_expiration_timestamp: Option<B2TimestampMillis>,
}

impl AuthSession {
    /// Assembles a session from already-validated endpoints.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        account_id: AccountId,
        token: String,
        api_url: String,
        download_url: String,
        s3_api_url: String,
        recommended_part_size: u64,
        absolute_minimum_part_size: u64,
        allowed: Allowed,
        application_key_expiration_timestamp: Option<B2TimestampMillis>,
    ) -> Self {
        Self {
            account_id,
            authorization_token: Secret::new(token),
            api_url,
            download_url,
            s3_api_url,
            recommended_part_size,
            absolute_minimum_part_size,
            allowed,
            application_key_expiration_timestamp,
        }
    }

    /// The authorization token. The one deliberate, auditable use of the secret.
    pub(crate) fn token(&self) -> &str {
        self.authorization_token.expose()
    }
}

impl std::fmt::Debug for AuthSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthSession")
            .field("account_id", &self.account_id)
            .field("authorization_token", &"[REDACTED]")
            .field("api_url", &crate::secret::redact_url(&self.api_url))
            .field(
                "download_url",
                &crate::secret::redact_url(&self.download_url),
            )
            .field("s3_api_url", &crate::secret::redact_url(&self.s3_api_url))
            .field("recommended_part_size", &self.recommended_part_size)
            .field(
                "absolute_minimum_part_size",
                &self.absolute_minimum_part_size,
            )
            .field("allowed", &self.allowed)
            .field(
                "application_key_expiration_timestamp",
                &self.application_key_expiration_timestamp,
            )
            .finish()
    }
}

#[cfg(test)]
mod debug_tests {
    #[test]
    fn session_debug_redacts_credentials_in_endpoints() {
        let response: crate::types::auth::AuthorizeAccountResponse = serde_json::from_str(
            include_str!("../../tests/fixtures/v4/authorize_account_master.json"),
        )
        .unwrap();
        let session = super::AuthSession::new(
            response.account_id,
            "session-canary".into(),
            "https://api.backblazeb2.com/?Authorization=session-canary".into(),
            "https://f000.backblazeb2.com/?Authorization=session-canary".into(),
            "https://s3.backblazeb2.com/?Authorization=session-canary".into(),
            5000000,
            5000000,
            response.api_info.storage_api.allowed,
            None,
        );
        for output in [format!("{session:?}"), format!("{session:#?}")] {
            assert!(!output.contains("session-canary"));
            for host in [
                "api.backblazeb2.com",
                "f000.backblazeb2.com",
                "s3.backblazeb2.com",
            ] {
                assert!(output.contains(host));
            }
            assert!(output.contains("[REDACTED]"));
        }
    }
}
