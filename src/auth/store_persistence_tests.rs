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
