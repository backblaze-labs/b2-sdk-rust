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
/// `Debug` and ordinary serialization redact the token. Use [`Self::to_persisted_json`] only
/// when saving to a private store that protects bearer credentials.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredSession {
    /// The application key ID this session authorizes.
    pub application_key_id: String,
    /// SHA-256 fingerprint of the application key. Missing fingerprints from older caches cause a miss.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application_key_hash: Option<String>,
    /// The authorized account ID.
    pub account_id: AccountId,
    /// The authorization token (secret; redacted in `Debug`, never the application key).
    #[serde(skip_serializing)]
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

impl StoredSession {
    /// Encodes a versioned session including its bearer token for private persistence.
    ///
    /// The returned JSON contains a live credential. Custom [`SessionStore`] implementations
    /// that serialize sessions must use this method instead of ordinary `serde_json` serialization,
    /// protect the result at rest, and avoid logging it. Deserialize it as `StoredSession`.
    pub fn to_persisted_json(&self) -> Result<Zeroizing<String>, SessionStoreError> {
        let mut value = serde_json::to_value(self)
            .map_err(|_| SessionStoreError::Invalid("cannot encode document".into()))?;
        let document = value
            .as_object_mut()
            .ok_or_else(|| SessionStoreError::Invalid("invalid document".into()))?;
        document.insert(
            "authorizationToken".into(),
            self.authorization_token.clone().into(),
        );
        document.insert("version".into(), 1.into());
        serde_json::to_string(&value)
            .map(Zeroizing::new)
            .map_err(|_| SessionStoreError::Invalid("cannot encode document".into()))
    }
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
/// Custom stores that persist JSON must call [`StoredSession::to_persisted_json`] when saving:
/// ordinary `serde_json` serialization omits the bearer token and cannot be round-tripped.
/// Protect persisted bytes as credentials and deserialize them as [`StoredSession`].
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
/// On Unix the parent must have no group or other access bits.
/// An existing session file must be exactly 0600. A bare filename uses the current directory.
/// Use a trusted directory tree. Existing parents may have special mode bits such as setgid.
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
/// let client = Client::new("key-id", "application-key", ClientOptions::new().with_session_store(store)).await;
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
        let bytes = read_document_bytes(file)?;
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
        let bytes = session.to_persisted_json()?;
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
        let mut temp = create_private_temp_file(self.parent())?;
        temp.write_all(bytes.as_bytes())?;
        temp.as_file().sync_all()?;
        persist_file(temp, &self.path)?;
        Ok(())
    }
}
// A file can grow after metadata() has checked its size.
fn read_document_bytes(reader: impl Read) -> Result<Zeroizing<Vec<u8>>, SessionStoreError> {
    let mut bytes = Zeroizing::new(Vec::new());
    reader.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(SessionStoreError::Invalid("oversized document".into()));
    }
    Ok(bytes)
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
fn create_private_temp_file(parent: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    // tempfile uses a random sibling name and exclusive create_new semantics. On Unix its
    // OpenOptions mode is at most 0600, so the file is private from the first open.
    let temp = tempfile::Builder::new()
        .prefix(".b2-session-")
        .tempfile_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Restore owner bits removed by the umask before any session data is written.
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(temp)
}

fn create_private_parent_if_missing(parent: &Path) -> std::io::Result<()> {
    match std::fs::metadata(parent) {
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    create_private_parent(parent)
}

fn create_private_parent(parent: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(not(unix))]
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    create_with_parent_retry(parent, || builder.create(parent))
}

fn create_with_parent_retry(
    parent: &Path,
    mut mkdir: impl FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut result = mkdir();
    if matches!(&result, Err(error) if error.kind() == std::io::ErrorKind::NotFound) {
        let ancestor = parent
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        create_private_parent_if_missing(ancestor)?;
        result = mkdir();
    }
    match result {
        Ok(()) => restore_parent_mode(parent),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

fn restore_parent_mode(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

        let opened = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(path)
        {
            Ok(directory) => {
                directory.set_permissions(std::fs::Permissions::from_mode(0o700))?;
                directory.metadata()?
            }
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                restore_unreadable_parent_mode(path)?
            }
            Err(error) => return Err(error),
        };
        let current = std::fs::symlink_metadata(path)?;
        verify_restored_directory(
            current.is_dir(),
            (opened.dev(), opened.ino()),
            (current.dev(), current.ino()),
        )?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn restore_unreadable_parent_mode(path: &Path) -> std::io::Result<std::fs::Metadata> {
    use rustix::fs::{AtFlags, Mode, OFlags, chmodat, open};

    // O_PATH acquires a directory handle even when umask removed every owner bit. Use
    // the verified procfs descriptor directory because fchmod cannot use an O_PATH fd.
    let directory = open(
        path,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    chmodat(
        rustix_linux_procfs::proc_self_fd()?,
        rustix::path::DecInt::from_fd(&directory),
        Mode::RWXU,
        AtFlags::empty(),
    )?;
    std::fs::File::from(directory).metadata()
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
use restore_parent_mode_at_path as restore_unreadable_parent_mode;

#[cfg(all(unix, any(test, not(any(target_os = "linux", target_os = "android")))))]
fn restore_parent_mode_at_path(path: &Path) -> std::io::Result<std::fs::Metadata> {
    use rustix::fs::{AtFlags, CWD, Mode, chmodat};

    let directory = std::fs::symlink_metadata(path)?;
    if !directory.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "session parent is not a directory",
        ));
    }
    // chmodat does not need permission to read the directory. Do not follow a
    // symlink if the final path component changes between inspection and chmod.
    chmodat(CWD, path, Mode::RWXU, AtFlags::SYMLINK_NOFOLLOW)?;
    Ok(directory)
}

#[cfg(unix)]
fn verify_restored_directory(
    is_directory: bool,
    (opened_device, opened_inode): (u64, u64),
    (current_device, current_inode): (u64, u64),
) -> std::io::Result<()> {
    if !is_directory || opened_device != current_device || opened_inode != current_inode {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "session directory changed while restoring permissions",
        ));
    }
    Ok(())
}

fn private_dir(path: &Path, create: bool) -> Result<bool, SessionStoreError> {
    if create {
        create_private_parent_if_missing(path)?;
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
                    "session directory {} must have no group or other access bits",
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
use persist_file_windows as persist_file;

#[cfg(any(windows, test))]
fn persist_file_windows(
    temp: tempfile::NamedTempFile,
    path: &Path,
) -> Result<(), SessionStoreError> {
    // Close the completed temp file before replacing the destination. On Windows,
    // std::fs::rename can use FileRenameInfoEx when MoveFileExW cannot replace a
    // destination held open by another FileStore instance.
    let temp_path = temp.into_temp_path();
    retry_windows_sharing_violation(|| std::fs::rename(&temp_path, path)).map_err(Into::into)
}

#[cfg(any(windows, test))]
fn retry_windows_sharing_violation(
    mut persist: impl FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match persist() {
            Err(error)
                if retryable_windows_sharing_violation(
                    &error,
                    std::time::Instant::now(),
                    deadline,
                ) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            result => return result,
        }
    }
}

#[cfg(any(windows, test))]
fn retryable_windows_sharing_violation(
    error: &std::io::Error,
    now: std::time::Instant,
    deadline: std::time::Instant,
) -> bool {
    matches!(error.raw_os_error(), Some(32 | 33)) && now < deadline
}

#[cfg(test)]
#[path = "store_persistence_tests.rs"]
mod persistence_tests;

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
