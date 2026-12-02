//! Session persistence (R8).
//!
//! A [`SessionStore`] caches an authorized session so a fresh `Client` can skip `b2_authorize_account`.
//! The default [`InMemoryStore`] holds it for the process; [`FileStore`] persists it as a JSON
//! document. The application key is **never** stored — only the token and endpoints, exactly the
//! fields blazer's `AuthData` persists. A corrupt, oversized (> 1 MiB) or key-mismatched file is a
//! cache miss, not an error, so construction falls back to a fresh authorize.
//! On Unix, existing FileStore parent directories must have no group, other, or special
//! permission bits. An unsafe parent disables best-effort persistence, so new clients reauthorize.

use crate::types::auth::Allowed;
use crate::types::{AccountId, B2TimestampMillis};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Maximum cached-session file size; a larger file is treated as corrupt (blazer
/// `maxAccountInfoFileBytes = 1 << 20`).
const MAX_BYTES: u64 = 1 << 20;

/// A persisted session snapshot. Carries the token and endpoints, never the application key.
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
            .field("authorization_token", &"<redacted>")
            .field("api_url", &self.api_url)
            .field("download_url", &self.download_url)
            .field("s3_api_url", &self.s3_api_url)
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
    /// Stores `session` on a best-effort basis. This method has no `Result`, so storage failures
    /// are not reported to the caller. On Unix, [`FileStore`] silently disables persistence when
    /// its parent directory has any group or other permission bit. Saves discard the error,
    /// loads miss, and each new client using that store reauthorizes.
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
/// Existing Unix parents must already have no group, other, or special permission bits.
/// With an unsafe parent, best-effort saves silently discard the error and loads miss.
/// A bare filename such as `session.json` uses the current directory as its parent.
#[derive(Debug)]
pub struct FileStore {
    path: PathBuf,
}

impl FileStore {
    /// Creates a store backed by `path`. The file is read and written lazily.
    ///
    /// On Unix, use a dedicated private parent directory (0700). For a bare filename, the parent
    /// is the current directory. Any group, other, or special permission bit on the parent
    /// silently disables persistence: [`SessionStore::save`] discards the error and returns `()`,
    /// [`SessionStore::load`] returns `None`, and each new client using this store reauthorizes.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    fn try_load(&self, application_key_id: &str) -> Option<StoredSession> {
        let parent = self
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        validate_private_parent(parent).ok()?;
        let meta = std::fs::metadata(&self.path).ok()?;
        if !meta.is_file() || !private_file_mode(&meta) || meta.len() > MAX_BYTES {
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
        let parent = self
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        create_private_parent_if_missing(parent)?;
        validate_private_parent(parent)?;

        let json = serde_json::to_vec(session)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let mut temp = create_private_temp_file(parent)?;
        temp.write_all(&json)?;
        temp.as_file().sync_all()?;
        persist_temp_file(temp, &self.path)?;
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

fn persist_temp_file(temp: tempfile::NamedTempFile, target: &Path) -> std::io::Result<()> {
    let (file, temp_path) = temp.into_parts();
    drop(file); // Close before the atomic replacement, as required on Windows.
    let mut candidate = Some(temp_path);
    retry_windows_sharing_violation(
        || {
            let path = candidate
                .take()
                .expect("failed persist restores the temporary path for retry");
            match path.persist(target) {
                Ok(()) => Ok(()),
                Err(error) => {
                    candidate = Some(error.path);
                    Err(error.error)
                }
            }
        },
        cfg!(windows),
    )
}

fn retry_windows_sharing_violation(
    mut rename: impl FnMut() -> std::io::Result<()>,
    windows: bool,
) -> std::io::Result<()> {
    let mut last_error = match rename() {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    if !windows || !is_windows_sharing_violation(&last_error) {
        return Err(last_error);
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
        match rename() {
            Ok(()) => return Ok(()),
            Err(error) if is_windows_sharing_violation(&error) => last_error = error,
            Err(error) => return Err(error),
        }
    }
    Err(last_error)
}

fn is_windows_sharing_violation(error: &std::io::Error) -> bool {
    matches!(error.raw_os_error(), Some(32 | 33))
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
    match builder.create(parent) {
        Ok(()) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let ancestor = parent
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            create_private_parent_if_missing(ancestor)?;
            create_private_parent(parent)
        }
        Err(error) => Err(error),
    }
}

fn validate_private_parent(parent: &Path) -> std::io::Result<()> {
    let metadata = std::fs::metadata(parent)?;
    if !metadata.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "session parent is not a directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o7077 != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "session directory must have no group, other, or special permission bits",
            ));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn private_file_mode(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o7777 == 0o600
}

#[cfg(not(unix))]
fn private_file_mode(_metadata: &std::fs::Metadata) -> bool {
    true
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::SessionStore;
    use super::{FileStore, StoredSession};
    use crate::types::{AccountId, auth::Allowed};

    fn private_temp_dir() -> tempfile::TempDir {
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
    fn windows_sharing_violation_retries_and_succeeds() {
        use std::cell::Cell;

        let attempts = Cell::new(0);
        let result = super::retry_windows_sharing_violation(
            || {
                let attempt = attempts.get() + 1;
                attempts.set(attempt);
                if attempt == 1 {
                    Err(std::io::Error::from_raw_os_error(32))
                } else {
                    Ok(())
                }
            },
            true,
        );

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
            super::create_private_parent_if_missing(parent).unwrap();
            assert_eq!(
                std::fs::metadata(parent).unwrap().permissions().mode() & 0o7777,
                0o700
            );
            return;
        }

        let dir = private_temp_dir();
        let parent = dir.path().join("created-under-restrictive-umask");
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg("umask 0200 && exec \"$@\"")
            .arg("sh")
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
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn file_store_save_load_round_trip() {
        let dir = private_temp_dir();
        let parent = dir.path().join("new-private-parent");
        let path = parent.join("session.json");
        let store = FileStore::new(&path);

        store.try_save(&session()).unwrap();
        let mut replacement = session();
        replacement.authorization_token = "updated-bearer-token".into();
        store.try_save(&replacement).unwrap();

        let loaded = store.try_load("test-key-id").expect("session round-trips");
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

        let result = store.try_save(&session());

        assert_eq!(
            result.unwrap_err().kind(),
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
            super::validate_private_parent(&parent).unwrap_err().kind(),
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
        store.save(&session());
        assert!(!path.exists(), "best-effort save must not write the cache");
        assert!(store.load("test-key-id").is_none());

        // An already cached session must also be ignored if the directory becomes permissive.
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        store.save(&session());
        assert!(store.load("test-key-id").is_some());
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(store.load("test-key-id").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn parent_with_special_mode_bits_is_rejected() {
        use std::os::unix::fs::PermissionsExt;

        let dir = private_temp_dir();
        for bit in [0o1000, 0o2000, 0o4000] {
            let mode = 0o700 | bit;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(
                std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o7777,
                mode
            );
            assert_eq!(
                super::validate_private_parent(dir.path())
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::PermissionDenied,
                "parent mode {mode:#o} must be rejected"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn session_file_with_special_mode_bits_is_rejected() {
        use std::os::unix::fs::PermissionsExt;

        let dir = private_temp_dir();
        let path = dir.path().join("session.json");
        FileStore::new(&path).try_save(&session()).unwrap();
        for bit in [0o1000, 0o2000, 0o4000] {
            let mode = 0o600 | bit;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            let metadata = std::fs::metadata(&path).unwrap();
            assert_eq!(metadata.permissions().mode() & 0o7777, mode);
            assert!(
                !super::private_file_mode(&metadata),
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

        FileStore::new(&path).try_save(&session()).unwrap();

        assert_eq!(std::fs::read(&victim).unwrap(), b"preserve this file");
        let loaded = FileStore::new(&path)
            .try_load("test-key-id")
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
        store.try_save(&session()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        assert!(store.try_load("test-key-id").is_none());
    }
}
