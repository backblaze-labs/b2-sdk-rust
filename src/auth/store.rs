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
        let mut temp = create_private_temp_file(self.parent())?;
        temp.write_all(&bytes)?;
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
    let mut builder = std::fs::DirBuilder::new();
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
    let mut candidate = Some(temp);
    retry_windows_sharing_violation(|| {
        match candidate
            .take()
            .expect("a failed persist returns the temporary file")
            .persist(path)
        {
            Ok(_) => Ok(()),
            Err(error) => {
                candidate = Some(error.file);
                Err(error.error)
            }
        }
    })
    .map_err(Into::into)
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
mod persistence_tests {
    use super::persist_file;
    use std::io::Write;

    #[test]
    fn windows_persistence_replaces_the_destination_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session");
        std::fs::write(&path, b"old").unwrap();
        let mut temp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        temp.write_all(b"new").unwrap();
        super::persist_file_windows(temp, &path).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"new");
    }

    #[test]
    fn windows_sharing_violation_stops_at_the_deadline() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        for code in [32, 33] {
            let err = std::io::Error::from_raw_os_error(code);
            assert!(super::retryable_windows_sharing_violation(
                &err,
                now,
                now + Duration::from_secs(1)
            ));
            assert!(!super::retryable_windows_sharing_violation(&err, now, now));
            assert!(!super::retryable_windows_sharing_violation(
                &err,
                now + Duration::from_secs(1),
                now
            ));
        }
    }

    #[test]
    fn windows_persistence_returns_an_unrelated_error_on_the_first_attempt() {
        let mut attempts = 0;
        let error = super::retry_windows_sharing_violation(|| {
            attempts += 1;
            assert_eq!(
                attempts, 1,
                "ordinary access denied must be returned immediately"
            );
            Err(std::io::Error::from_raw_os_error(5))
        })
        .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(5));
    }

    #[cfg(unix)]
    #[test]
    fn path_based_directory_mode_restoration_checks_file_type() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ordinary-file");
        std::fs::write(&file, b"").unwrap();
        let err = super::restore_parent_mode_at_path(&file).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        // Exercise the chmod operation that this OS actually uses. Linux uses a
        // procfs descriptor because rustix rejects chmodat(SYMLINK_NOFOLLOW) there.
        super::restore_unreadable_parent_mode(dir.path()).unwrap();
        assert_eq!(
            dir.path().metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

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
    fn keyed_clear_succeeds_if_another_writer_removed_the_checked_file() {
        use super::SessionStore;
        let dir = super::tests::private_temp_dir();
        let path = dir.path().join("session.json");
        let store = super::FileStore::new(&path);
        store.save(&synthetic_session("key-a", "token-a")).unwrap();
        store
            .clear_locked("key-a", || std::fs::remove_file(&path).unwrap())
            .unwrap();
        assert!(!path.exists());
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

#[cfg(test)]
mod tests {
    use super::SessionStore;
    use super::{FileStore, StoredSession};
    use crate::types::{AccountId, auth::Allowed};

    #[cfg(unix)]
    fn io_kind(error: super::SessionStoreError) -> std::io::ErrorKind {
        match error {
            super::SessionStoreError::Io(error) => error.kind(),
            other => panic!("expected an I/O error, got {other:?}"),
        }
    }

    pub(super) fn private_temp_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        dir
    }

    fn session() -> StoredSession {
        StoredSession {
            application_key_id: "test-key-id".into(),
            account_id: AccountId::new("test-account").unwrap(),
            authorization_token: "test-bearer-token".into(),
            api_url: "https://api.example.test".into(),
            download_url: "https://download.example.test".into(),
            s3_api_url: "https://s3.example.test".into(),
            recommended_part_size: 100,
            absolute_minimum_part_size: 50,
            allowed: Allowed {
                buckets: None,
                capabilities: Vec::new(),
                name_prefix: None,
            },
            application_key_expiration_timestamp: None,
        }
    }

    #[test]
    fn directory_creation_retries_only_a_missing_parent() {
        use std::io::ErrorKind::{AlreadyExists, NotFound, PermissionDenied};
        let root = private_temp_dir();
        for (first, second, expected) in [
            (PermissionDenied, None, Some(PermissionDenied)),
            (NotFound, Some(AlreadyExists), None),
            (NotFound, Some(PermissionDenied), Some(PermissionDenied)),
        ] {
            let parent = root.path().join("nested").join("private");
            let mut errors = [Some(first), second].into_iter().flatten();
            let result = super::create_with_parent_retry(&parent, || {
                Err(errors.next().expect("unexpected mkdir retry").into())
            });
            assert_eq!(result.err().map(|error| error.kind()), expected);
            assert!(errors.next().is_none());
        }
    }

    #[cfg(unix)]
    #[test]
    fn restoring_a_regular_file_reports_the_directory_open_error() {
        let root = private_temp_dir();
        let file = root.path().join("regular");
        std::fs::write(&file, []).unwrap();
        assert_eq!(
            super::restore_parent_mode(&file).unwrap_err().kind(),
            std::io::ErrorKind::NotADirectory
        );
    }

    #[test]
    fn missing_private_directory_is_only_created_on_request() {
        let root = private_temp_dir();
        let parent = root.path().join("missing");
        assert!(!super::private_dir(&parent, false).unwrap());
        assert!(!parent.exists());
        assert!(super::private_dir(&parent, true).unwrap());
        assert!(parent.is_dir());
        assert!(super::private_dir(&parent, false).unwrap());
    }

    #[test]
    fn session_read_detects_growth_past_the_checked_length() {
        // Simulate a regular file growing between metadata() and the read.
        let mut bytes = std::io::Cursor::new(vec![b'a'; (super::MAX_BYTES + 2) as usize]);
        assert!(matches!(
            super::read_document_bytes(&mut bytes),
            Err(super::SessionStoreError::Invalid(reason)) if reason == "oversized document"
        ));
        assert_eq!(bytes.position(), super::MAX_BYTES + 1);
    }

    #[test]
    fn saving_to_a_directory_reports_invalid_input() {
        let dir = private_temp_dir();
        let target = dir.path().join("session");
        std::fs::create_dir(&target).unwrap();
        let error = FileStore::new(&target).save(&session()).unwrap_err();
        assert!(matches!(error, super::SessionStoreError::Io(e)
            if e.kind() == std::io::ErrorKind::InvalidInput));
        assert!(target.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn invalid_session_path_returns_before_creating_a_temporary_file() {
        let dir = private_temp_dir();
        let parent = std::fs::File::open(dir.path()).unwrap();
        parent
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(86400))
            .unwrap();
        let before = parent.metadata().unwrap().modified().unwrap();
        let store = FileStore::new(dir.path().join("invalid\0name"));
        assert_eq!(
            io_kind(store.save(&session()).unwrap_err()),
            std::io::ErrorKind::InvalidInput
        );
        assert_eq!(
            parent.metadata().unwrap().modified().unwrap(),
            before,
            "validating an invalid path created a temporary file"
        );
    }

    #[cfg(unix)]
    #[test]
    fn restored_directory_must_still_have_its_original_device_and_inode() {
        let identity = (1, 2);
        assert!(super::verify_restored_directory(true, identity, identity).is_ok());
        for (is_dir, current) in [(true, (1, 3)), (true, (4, 2)), (false, identity)] {
            let error = super::verify_restored_directory(is_dir, identity, current).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        }
    }

    #[cfg(unix)]
    #[test]
    fn parent_metadata_errors_propagate_to_the_caller() {
        use std::os::unix::fs::symlink;
        let dir = private_temp_dir();
        let path = dir.path().join("loop");
        symlink("loop", &path).unwrap();
        let expected = std::fs::metadata(&path).unwrap_err().kind();
        assert_eq!(
            super::create_private_parent_if_missing(&path)
                .unwrap_err()
                .kind(),
            expected
        );
        assert_eq!(
            io_kind(super::private_dir(&path, false).unwrap_err()),
            expected
        );
    }

    #[test]
    fn windows_sharing_violation_retries_and_succeeds() {
        use std::cell::Cell;

        let attempts = Cell::new(0);
        let result = super::retry_windows_sharing_violation(|| {
            let attempt = attempts.get() + 1;
            attempts.set(attempt);
            if attempt == 1 {
                Err(std::io::Error::from_raw_os_error(32))
            } else {
                Ok(())
            }
        });

        assert!(result.is_ok());
        assert_eq!(attempts.get(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn temporary_session_file_is_private_when_created() {
        use std::os::unix::fs::PermissionsExt;

        let dir = private_temp_dir();
        let temp = super::create_private_temp_file(dir.path()).unwrap();

        assert_eq!(
            temp.as_file().metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[cfg(unix)]
    #[test]
    fn temporary_session_file_has_mode_0600_under_owner_mask() {
        use std::os::unix::fs::PermissionsExt;

        const CHILD_DIR: &str = "B2_TEST_SESSION_UMASK_DIR";
        if let Some(parent) = std::env::var_os(CHILD_DIR) {
            let temp = super::create_private_temp_file(std::path::Path::new(&parent)).unwrap();
            assert_eq!(
                temp.as_file().metadata().unwrap().permissions().mode() & 0o7777,
                0o600,
                "the empty temp file must already have mode 0600"
            );
            return;
        }

        // A child process isolates the umask from every other test thread.
        let dir = private_temp_dir();
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg("umask 0200 && exec \"$@\"")
            .arg("sh")
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "auth::store::tests::temporary_session_file_has_mode_0600_under_owner_mask",
            ])
            .env(CHILD_DIR, dir.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "isolated umask check failed:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(unix)]
    #[test]
    fn created_session_parent_has_mode_0700_under_owner_mask() {
        use std::os::unix::fs::PermissionsExt;

        const CHILD_DIR: &str = "B2_TEST_SESSION_PARENT_UMASK_DIR";
        if let Some(path) = std::env::var_os(CHILD_DIR) {
            let parent = std::path::Path::new(&path);
            let store = FileStore::new(parent.join("session.json"));
            store.save(&session()).unwrap();
            assert!(store.load("test-key-id").unwrap().is_some());
            assert_eq!(
                std::fs::metadata(parent).unwrap().permissions().mode() & 0o7777,
                0o700
            );
            return;
        }

        let dir = private_temp_dir();
        for mask in ["0200", "0700"] {
            let parent = dir.path().join(mask).join("cache");
            let output = std::process::Command::new("sh")
                .args(["-c", "umask \"$1\" && shift && exec \"$@\"", "sh", mask])
                .arg(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "auth::store::tests::created_session_parent_has_mode_0700_under_owner_mask",
                ])
                .env(CHILD_DIR, &parent)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed;"),
                "umask {mask}: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn file_store_save_load_round_trip() {
        let dir = private_temp_dir();
        let parent = dir.path().join("new-private-parent");
        let path = parent.join("session.json");
        let store = FileStore::new(&path);

        store.save(&session()).unwrap();
        let mut replacement = session();
        replacement.authorization_token = "updated-bearer-token".into();
        store.save(&replacement).unwrap();

        let loaded = store
            .load("test-key-id")
            .unwrap()
            .expect("session round-trips");
        assert_eq!(loaded.authorization_token, "updated-bearer-token");
        assert_eq!(loaded.api_url, "https://api.example.test");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(parent).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn save_rejects_existing_parent_with_group_or_other_permissions_without_chmod() {
        use std::os::unix::fs::PermissionsExt;

        let dir = private_temp_dir();
        let parent = dir.path().join("shared");
        std::fs::create_dir(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        let store = FileStore::new(parent.join("session.json"));

        let result = store.save(&session());

        assert_eq!(
            io_kind(result.unwrap_err()),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            std::fs::metadata(&parent).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[cfg(unix)]
    #[test]
    fn racing_parent_creation_preserves_existing_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = private_temp_dir();
        let parent = dir.path().join("concurrently-created");
        // Simulate another process creating the final component after the metadata check.
        std::fs::create_dir(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        super::create_private_parent(&parent).unwrap();
        assert_eq!(
            std::fs::metadata(&parent).unwrap().permissions().mode() & 0o7777,
            0o755
        );
        assert_eq!(
            io_kind(super::private_dir(&parent, false).unwrap_err()),
            std::io::ErrorKind::PermissionDenied
        );
        assert!(!parent.join("session.json").exists());
    }

    #[cfg(unix)]
    #[test]
    fn permissive_parent_disables_best_effort_persistence() {
        use std::os::unix::fs::PermissionsExt;

        let dir = private_temp_dir();
        let path = dir.path().join("session.json");
        let store = FileStore::new(&path);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            io_kind(store.save(&session()).unwrap_err()),
            std::io::ErrorKind::PermissionDenied
        );
        assert!(!path.exists(), "save must not write the cache");
        assert_eq!(
            io_kind(store.load("test-key-id").unwrap_err()),
            std::io::ErrorKind::PermissionDenied
        );

        // An already cached session must also be ignored if the directory becomes permissive.
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        store.save(&session()).unwrap();
        assert!(store.load("test-key-id").unwrap().is_some());
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            io_kind(store.load("test-key-id").unwrap_err()),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[cfg(unix)]
    #[test]
    fn parent_mode_restore_rejects_a_symlink_without_changing_its_target() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let root = private_temp_dir();
        let directory = root.path().join("other-directory");
        let link = root.path().join("linked-directory");
        std::fs::create_dir(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o750)).unwrap();
        symlink(&directory, &link).unwrap();

        assert!(super::restore_parent_mode(&link).is_err());
        assert!(super::restore_unreadable_parent_mode(&link).is_err());
        let mode = std::fs::metadata(&directory).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o750);

        // An existing symlink into a trusted private directory can still be used as a cache parent.
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        let store = FileStore::new(link.join("session.json"));
        store.save(&session()).unwrap();
        assert!(store.load("test-key-id").unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn private_parent_with_special_mode_bits_is_accepted_without_chmod() {
        use std::os::unix::fs::PermissionsExt;

        let dir = private_temp_dir();
        let store = FileStore::new(dir.path().join("session.json"));
        for mode in [0o1700, 0o2700, 0o4700] {
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
            let mode_on_disk =
                || std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o7777;
            assert_eq!(mode_on_disk(), mode);
            store.save(&session()).unwrap();
            assert!(store.load("test-key-id").unwrap().is_some());
            assert_eq!(mode_on_disk(), mode);
        }
    }

    #[cfg(unix)]
    #[test]
    fn session_file_with_special_mode_bits_is_rejected() {
        use std::os::unix::fs::PermissionsExt;

        let dir = private_temp_dir();
        let path = dir.path().join("session.json");
        FileStore::new(&path).save(&session()).unwrap();
        for bit in [0o1000, 0o2000, 0o4000] {
            let mode = 0o600 | bit;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            let metadata = std::fs::metadata(&path).unwrap();
            assert_eq!(metadata.permissions().mode() & 0o7777, mode);
            assert!(
                super::check_private_file(&metadata).is_err(),
                "file mode {mode:#o} must be rejected"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn save_does_not_follow_the_legacy_temp_path_symlink() {
        use std::os::unix::fs::symlink;

        let dir = private_temp_dir();
        let path = dir.path().join("session.json");
        let victim = dir.path().join("unrelated.txt");
        std::fs::write(&victim, b"preserve this file").unwrap();
        symlink(&victim, path.with_extension("tmp")).unwrap();

        FileStore::new(&path).save(&session()).unwrap();

        assert_eq!(std::fs::read(&victim).unwrap(), b"preserve this file");
        let loaded = FileStore::new(&path)
            .load("test-key-id")
            .unwrap()
            .expect("session was saved");
        assert_eq!(loaded.authorization_token, "test-bearer-token");
    }

    #[cfg(unix)]
    #[test]
    fn load_rejects_session_file_with_mode_0644() {
        use std::os::unix::fs::PermissionsExt;

        let dir = private_temp_dir();
        let path = dir.path().join("session.json");
        let store = FileStore::new(&path);
        store.save(&session()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        assert_eq!(
            io_kind(store.load("test-key-id").unwrap_err()),
            std::io::ErrorKind::PermissionDenied
        );
    }
}
