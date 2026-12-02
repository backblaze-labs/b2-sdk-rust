//! Session persistence (R8).
//!
//! A [`SessionStore`] caches an authorized session so a fresh `Client` can skip `b2_authorize_account`.
//! The default [`InMemoryStore`] holds it for the process; [`FileStore`] persists it as a JSON
//! document. The application key is **never** stored — only the token and endpoints, exactly the
//! fields blazer's `AuthData` persists. A corrupt, oversized (> 1 MiB) or key-mismatched file is a
//! cache miss, not an error, so construction falls back to a fresh authorize.

use crate::types::auth::Allowed;
use crate::types::{AccountId, B2TimestampMillis};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Mutex;

/// Maximum cached-session file size; a larger file is treated as corrupt (blazer
/// `maxAccountInfoFileBytes = 1 << 20`).
const MAX_BYTES: u64 = 1 << 20;

/// A persisted session snapshot. Carries the token and endpoints, never the application key.
/// `Debug` redacts the token and query credentials in signed endpoint URLs; persistence and explicit fields retain raw values.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredSession {
    /// The application key ID this session authorizes; a cached session is reused only for a match.
    pub application_key_id: String,
    /// The authorized account ID.
    pub account_id: AccountId,
    /// The authorization token (secret; redacted in `Debug`, never the application key).
    pub authorization_token: String,
    /// Base URL for API calls.
    pub api_url: String,
    /// Base URL for downloads.
    pub download_url: String,
    /// S3-compatible endpoint.
    pub s3_api_url: String,
    /// Recommended large-file part size in bytes.
    pub recommended_part_size: u64,
    /// Smallest allowed part size in bytes.
    pub absolute_minimum_part_size: u64,
    /// The key's scope.
    pub allowed: Allowed,
    /// Key expiry, if any.
    #[serde(default)]
    pub application_key_expiration_timestamp: Option<B2TimestampMillis>,
}

impl fmt::Debug for StoredSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredSession")
            .field("application_key_id", &self.application_key_id)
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
            .finish_non_exhaustive()
    }
}

/// A cache for an authorized session, keyed by application key ID.
pub trait SessionStore: Send + Sync + fmt::Debug {
    /// Returns a cached session for `application_key_id`, or `None` on any miss (absent, corrupt,
    /// oversized or key-mismatched).
    fn load(&self, application_key_id: &str) -> Option<StoredSession>;
    /// Stores `session`. Best-effort: a failure leaves the cache empty rather than erroring.
    fn save(&self, session: &StoredSession);
}

/// The default store: holds one session per key ID for the life of the process.
#[derive(Debug, Default)]
pub struct InMemoryStore {
    sessions: Mutex<HashMap<String, StoredSession>>,
}

impl InMemoryStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl SessionStore for InMemoryStore {
    fn load(&self, application_key_id: &str) -> Option<StoredSession> {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(application_key_id)
            .cloned()
    }

    fn save(&self, session: &StoredSession) {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session.application_key_id.clone(), session.clone());
    }
}

/// A file-backed store. Writes a JSON document atomically with a private parent directory (0700) and
/// a private file (0600) on Unix. Reuses a session only for the same key ID with all fields present.
#[derive(Debug)]
pub struct FileStore {
    path: PathBuf,
}

impl FileStore {
    /// Creates a store backed by `path`. The file is read and written lazily.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    fn try_load(&self, application_key_id: &str) -> Option<StoredSession> {
        let meta = std::fs::metadata(&self.path).ok()?;
        if meta.len() > MAX_BYTES {
            return None;
        }
        let bytes = std::fs::read(&self.path).ok()?;
        if bytes.len() as u64 > MAX_BYTES {
            return None;
        }
        let session: StoredSession = serde_json::from_slice(&bytes).ok()?;
        (session.application_key_id == application_key_id).then_some(session)
    }

    fn try_save(&self, session: &StoredSession) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
            set_private_dir(parent);
        }
        let json = serde_json::to_vec(session)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        // Write to a sibling temp file, then rename over the target so a reader never sees a
        // half-written document.
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, &json)?;
        set_private_file(&tmp);
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

impl SessionStore for FileStore {
    fn load(&self, application_key_id: &str) -> Option<StoredSession> {
        self.try_load(application_key_id)
    }

    fn save(&self, session: &StoredSession) {
        let _ = self.try_save(session);
    }
}

#[cfg(unix)]
fn set_private_dir(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
}

#[cfg(unix)]
fn set_private_file(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn set_private_dir(_path: &std::path::Path) {}

#[cfg(not(unix))]
fn set_private_file(_path: &std::path::Path) {}
