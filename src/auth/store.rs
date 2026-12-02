//! Session persistence (R8).
//!
//! A [`SessionStore`] caches an authorized session so a fresh `Client` can skip `b2_authorize_account`.
//! The default [`InMemoryStore`] holds it for the process; [`FileStore`] persists it as a JSON
//! document. The application key is **never** stored — only the token and endpoints, exactly the
//! fields blazer's `AuthData` persists. A corrupt, oversized (> 1 MiB) or key-mismatched file is a
//! cache miss for `Client::new`; direct store loads report corruption as `SessionStoreError::Invalid`.
//! Clearing is best-effort by key ID, without cross-process locking: another writer can race the
//! identity check and removal. An unidentifiable corrupt cache is left in place until a later save.

use crate::types::auth::Allowed;
use crate::types::{AccountId, B2TimestampMillis};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use zeroize::Zeroizing;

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

/// A failure loading, writing, or clearing a session cache.
#[derive(Debug)]
#[non_exhaustive]
pub enum SessionStoreError {
    /// The stored document is corrupt, unsupported or too large.
    Invalid(String),
    /// A filesystem or other I/O failure, including unsafe permissions.
    Io(std::io::Error),
}
impl fmt::Display for SessionStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(_) => f.write_str("invalid stored session"),
            Self::Io(e) => write!(f, "session store I/O: {e}"),
        }
    }
}
impl std::error::Error for SessionStoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}
impl From<std::io::Error> for SessionStoreError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// A cache for authorized sessions. `Invalid` means corrupt data, not an I/O failure.
/// Methods execute on the client's blocking pool; custom implementations must be thread-safe.
pub trait SessionStore: Send + Sync + fmt::Debug {
    /// Load a matching cached session, or return `None` for a missing or different key.
    fn load(&self, application_key_id: &str) -> Result<Option<StoredSession>, SessionStoreError>;
    /// Save a session; construction failures are returned, refresh failures are queued as warnings.
    fn save(&self, session: &StoredSession) -> Result<(), SessionStoreError>;
    /// Clear a stale session for this key. A missing entry is not an error; refresh failures are queued as warnings.
    fn clear(&self, application_key_id: &str) -> Result<(), SessionStoreError>;
}

/// The default in-memory session cache.
#[derive(Debug, Default)]
pub struct InMemoryStore {
    sessions: Mutex<HashMap<String, StoredSession>>,
}
impl InMemoryStore {
    /// Creates an empty cache.
    pub fn new() -> Self {
        Self::default()
    }
}
impl SessionStore for InMemoryStore {
    fn load(&self, id: &str) -> Result<Option<StoredSession>, SessionStoreError> {
        Ok(self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned())
    }
    fn save(&self, session: &StoredSession) -> Result<(), SessionStoreError> {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session.application_key_id.clone(), session.clone());
        Ok(())
    }
    fn clear(&self, id: &str) -> Result<(), SessionStoreError> {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        Ok(())
    }
}

/// File-backed authorization cache. The caller supplies the path and keeps its directory private.
/// It contains a bearer token, but never the application key; it is not encrypted at rest.
/// On Unix the parent must have no group/other access and an existing file must be exactly 0600.
/// On Windows mode bits do not enforce privacy; use a directory protected by an appropriate ACL.
/// Corrupt or oversized data is `Invalid` and is treated as a cache miss by `Client::new`; I/O
/// errors, including unsafe permissions, are returned. Concurrent processes use atomic replacement
/// rather than cross-process locks, so the last complete write wins. A keyed clear checks the
/// cached key before removing it, but that check is not atomic with a concurrent process's write;
/// avoid sharing one cache path between different application keys.
/// When migrating from a store that accepted loose modes, use a dedicated private directory
/// (0700 on Unix) and a 0600 session file. The store does not change existing permissions.
/// FileStore::new is infallible and does not access the filesystem. Validation occurs during
/// Client::new or the first direct store operation; unsafe modes return a session-store I/O error.
/// This follows [blazer's cache mode checks](https://github.com/Backblaze/blazer/blob/cc4052204b1728ced3f93c9e512083383f984058/b2/accountinfo.go#L263-L295).
///
/// ```no_run
/// use std::sync::Arc;
/// use b2_sdk::{Client, ClientOptions, ErrorKind};
/// use b2_sdk::auth::FileStore;
/// # async fn example() -> Result<(), b2_sdk::Error> {
/// let store = Arc::new(FileStore::new("/private/path/session.json"));
/// let client = Client::new("key-id", "application-key", ClientOptions::new().session_store(store)).await;
/// match client {
///     Ok(_client) => {},
///     Err(e) if e.kind() == ErrorKind::SessionStore => return Err(e),
///     Err(e) => return Err(e),
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct FileStore {
    path: PathBuf,
    gate: Mutex<()>,
}
impl FileStore {
    /// Create a file store. The path is not opened until the first store operation.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            gate: Mutex::new(()),
        }
    }
    fn parent(&self) -> &Path {
        self.path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
    }
    fn read_locked(&self, id: &str) -> Result<Option<StoredSession>, SessionStoreError> {
        if !private_dir(self.parent(), false)? {
            return Ok(None);
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = match opts.open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let meta = file.metadata()?;
        check_private_file(&meta)?;
        if !meta.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "session path is not a file",
            )
            .into());
        }
        if meta.len() > MAX_BYTES {
            return Err(SessionStoreError::Invalid("oversized document".into()));
        }
        let mut bytes = Zeroizing::new(Vec::new());
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(SessionStoreError::Invalid("oversized document".into()));
        }
        let mut value: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|_| SessionStoreError::Invalid("invalid JSON".into()))?;
        if value.get("version").and_then(serde_json::Value::as_u64) != Some(1) {
            return Err(SessionStoreError::Invalid("unsupported version".into()));
        }
        value
            .as_object_mut()
            .ok_or_else(|| SessionStoreError::Invalid("invalid document".into()))?
            .remove("version");
        let session: StoredSession = serde_json::from_value(value)
            .map_err(|_| SessionStoreError::Invalid("incomplete document".into()))?;
        Ok((session.application_key_id == id).then_some(session))
    }
    // The test-only callback synchronizes a second process precisely after the key read.
    fn clear_locked(
        &self,
        id: &str,
        #[cfg(test)] after_match: impl FnOnce(),
    ) -> Result<(), SessionStoreError> {
        let _guard = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        // This read and removal are not an atomic compare-and-delete across processes.
        match self.read_locked(id) {
            Ok(None) | Err(SessionStoreError::Invalid(_)) => return Ok(()),
            Ok(Some(_)) => (),
            Err(error) => return Err(error),
        }
        #[cfg(test)]
        after_match();
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
    fn save_locked(&self, session: &StoredSession) -> Result<(), SessionStoreError> {
        let mut value = serde_json::to_value(session)
            .map_err(|_| SessionStoreError::Invalid("cannot encode document".into()))?;
        value
            .as_object_mut()
            .ok_or_else(|| SessionStoreError::Invalid("invalid document".into()))?
            .insert("version".into(), 1.into());
        let bytes = Zeroizing::new(
            serde_json::to_vec(&value)
                .map_err(|_| SessionStoreError::Invalid("cannot encode document".into()))?,
        );
        if bytes.len() as u64 > MAX_BYTES {
            return Err(SessionStoreError::Invalid("oversized document".into()));
        }
        private_dir(self.parent(), true)?;
        match std::fs::symlink_metadata(&self.path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "session path is not a regular file",
                    )
                    .into());
                }
                check_private_file(&meta)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let mut temp = tempfile::NamedTempFile::new_in(self.parent())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            temp.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        temp.write_all(&bytes)?;
        temp.as_file().sync_all()?;
        persist_file(temp, &self.path)?;
        Ok(())
    }
}
impl SessionStore for FileStore {
    fn load(&self, id: &str) -> Result<Option<StoredSession>, SessionStoreError> {
        let _guard = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        self.read_locked(id)
    }
    fn save(&self, session: &StoredSession) -> Result<(), SessionStoreError> {
        let _guard = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        self.save_locked(session)
    }
    fn clear(&self, id: &str) -> Result<(), SessionStoreError> {
        #[cfg(test)]
        {
            self.clear_locked(id, || {})
        }
        #[cfg(not(test))]
        {
            self.clear_locked(id)
        }
    }
}
fn private_dir(path: &Path, create: bool) -> Result<bool, SessionStoreError> {
    if create {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(path)?;
    }
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    if !meta.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "session parent is not a directory",
        )
        .into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "session directory {} must have no group/other permissions",
                    path.display()
                ),
            )
            .into());
        }
    }
    Ok(true)
}
fn check_private_file(meta: &std::fs::Metadata) -> Result<(), SessionStoreError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o7777 != 0o600 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "session file must have mode 0600",
            )
            .into());
        }
    }
    #[cfg(not(unix))]
    let _ = meta;
    Ok(())
}
#[cfg(not(windows))]
fn persist_file(temp: tempfile::NamedTempFile, path: &Path) -> Result<(), SessionStoreError> {
    temp.persist(path)
        .map(|_| ())
        .map_err(|error| error.error.into())
}

#[cfg(windows)]
fn persist_file(mut temp: tempfile::NamedTempFile, path: &Path) -> Result<(), SessionStoreError> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match temp.persist(path) {
            Ok(_) => return Ok(()),
            Err(error) => {
                if matches!(error.error.raw_os_error(), Some(32 | 33))
                    && std::time::Instant::now() < deadline
                {
                    temp = error.file;
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    continue;
                }
                return Err(error.error.into());
            }
        }
    }
}

#[cfg(test)]
mod persistence_tests {
    use super::persist_file;
    use std::io::Write;

    fn synthetic_session(key: &str, token: &str) -> super::StoredSession {
        serde_json::from_value(serde_json::json!({
            "applicationKeyId": key, "accountId": "synthetic-account", "authorizationToken": token,
            "apiUrl": "https://api000.backblazeb2.com", "downloadUrl": "https://f000.backblazeb2.com",
            "s3ApiUrl": "https://s3.us-west-000.backblazeb2.com", "recommendedPartSize": 100000000,
            "absoluteMinimumPartSize": 5000000, "allowed": {"buckets": null, "capabilities": ["listBuckets"], "namePrefix": null}
        })).unwrap()
    }

    #[test]
    fn subprocess_replaces_cache_helper() {
        use super::SessionStore;
        let Some(path) = std::env::var_os("B2_SDK_TEST_REPLACE_CACHE") else {
            return;
        };
        super::FileStore::new(path)
            .save(&synthetic_session("key-b", "token-b"))
            .unwrap();
    }

    #[test]
    fn separate_process_replacement_interleaves_with_keyed_clear() {
        use super::SessionStore;
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let path = dir.path().join("session.json");
        let store = super::FileStore::new(&path);
        store.save(&synthetic_session("key-a", "token-a")).unwrap();
        let replace_in_process = || {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "auth::store::persistence_tests::subprocess_replaces_cache_helper",
                    "--nocapture",
                ])
                .env("B2_SDK_TEST_REPLACE_CACHE", &path)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "writer subprocess failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let other = super::FileStore::new(&path);
            assert_eq!(
                other.load("key-b").unwrap().unwrap().authorization_token,
                "token-b"
            );
            assert!(
                other.load("key-a").unwrap().is_none(),
                "a wrong-key session is never adopted"
            );
        };
        // A has checked key-a, then a distinct process atomically writes key-b before A removes.
        store.clear_locked("key-a", replace_in_process).unwrap();
        assert!(store.load("key-a").unwrap().is_none());
        assert!(
            store.load("key-b").unwrap().is_none(),
            "documented race is a cache miss"
        );
        // A fresh replacement from another process is retained when clearing the wrong key.
        replace_in_process();
        store.clear("key-a").unwrap();
        assert_eq!(
            store.load("key-b").unwrap().unwrap().authorization_token,
            "token-b"
        );
        store.clear("key-b").unwrap();
        store.clear("key-b").unwrap();
        assert!(store.load("key-b").unwrap().is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            replace_in_process();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(matches!(
                store.clear("key-b"),
                Err(super::SessionStoreError::Io(_))
            ));
            assert!(path.exists());
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    #[test]
    fn keyed_clear_reports_remove_failure() {
        use super::SessionStore;
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let path = dir.path().join("session.json");
        let store = super::FileStore::new(&path);
        store.save(&synthetic_session("key-a", "token-a")).unwrap();
        // Replace the checked file with a directory before remove_file; this fails on Unix and Windows.
        let result = store.clear_locked("key-a", || {
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
        });
        assert!(matches!(result, Err(super::SessionStoreError::Io(_))));
        assert!(path.is_dir());
    }

    #[test]
    fn failed_replacement_removes_the_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut temp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        temp.write_all(b"synthetic").unwrap();
        let temporary_path = temp.path().to_owned();
        assert!(persist_file(temp, dir.path()).is_err());
        assert!(!temporary_path.exists());
        assert!(dir.path().is_dir());
    }
}
