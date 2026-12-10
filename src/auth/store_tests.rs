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
        application_key_hash: Some("test-key-hash".into()),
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
        let mode_on_disk = || std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o7777;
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
