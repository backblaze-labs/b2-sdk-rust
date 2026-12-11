#![cfg(feature = "simulator")]
use b2_sdk::auth::{FileStore, InMemoryStore, SessionStore, SessionStoreError, StoredSession};
use b2_sdk::transport::Simulator;
use b2_sdk::{Client, ClientOptions};
use std::sync::Arc;

fn private_tempdir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    dir
}
fn session() -> StoredSession {
    serde_json::from_value(serde_json::json!({
        "applicationKeyId":"synthetic-id", "accountId":"synthetic-account", "authorizationToken":"synthetic-token",
        "apiUrl":"https://api000.backblazeb2.com", "downloadUrl":"https://f000.backblazeb2.com",
        "s3ApiUrl":"https://s3.us-west-000.backblazeb2.com", "recommendedPartSize":100000000,
        "absoluteMinimumPartSize":5000000, "allowed":{"buckets":[{"id":"bucket-id","name":"synthetic-bucket"}],"capabilities":["listBuckets"],"namePrefix":"prefix/"}
    })).unwrap()
}
#[test]
fn custom_json_store_round_trips_token_via_explicit_persistence() {
    let original = session();
    let ordinary = serde_json::to_string(&original).unwrap();
    assert!(!ordinary.contains("synthetic-token"));
    assert!(
        serde_json::from_str::<StoredSession>(&ordinary)
            .unwrap_err()
            .to_string()
            .contains("missing field `authorizationToken`")
    );

    let persisted = original.to_persisted_json().unwrap();
    assert!(!format!("{persisted:?}").contains("synthetic-token"));
    let restored: StoredSession = serde_json::from_str(&persisted).unwrap();
    assert_eq!(restored.authorization_token, "synthetic-token");
    assert_eq!(restored.application_key_id, "synthetic-id");
}
#[test]
fn in_memory_store_round_trips_and_clears_only_the_requested_key() {
    let store = InMemoryStore::new();
    let first = session();
    let mut second = first.clone();
    second.application_key_id = "second".into();
    second.authorization_token = "second-token".into();
    store.save(&first).unwrap();
    store.save(&second).unwrap();
    assert_eq!(
        store
            .load(&first.application_key_id)
            .unwrap()
            .unwrap()
            .authorization_token,
        first.authorization_token
    );
    store.clear(&first.application_key_id).unwrap();
    assert!(store.load(&first.application_key_id).unwrap().is_none());
    assert_eq!(
        store.load("second").unwrap().unwrap().authorization_token,
        second.authorization_token
    );
}

#[test]
fn store_errors_distinguish_invalid_cache_from_io() {
    let invalid = SessionStoreError::Invalid("private diagnostic".into());
    assert_eq!(invalid.to_string(), "invalid stored session");
    let io = SessionStoreError::from(std::io::Error::other("permission denied"));
    assert_eq!(io.to_string(), "session store I/O: permission denied");
}

#[test]
fn save_and_load_complete_session_without_application_key() {
    let dir = private_tempdir();
    let path = dir.path().join("cache").join("session.json");
    let store = FileStore::new(&path);
    store.save(&session()).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("synthetic-application-key"));
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["version"], 1);
    let restored = store.load("synthetic-id").unwrap().unwrap();
    assert_eq!(restored.allowed.name_prefix.as_deref(), Some("prefix/"));
    assert!(!format!("{restored:?}").contains("synthetic-token"));
    assert!(store.load("other-id").unwrap().is_none());
}
#[test]
fn corrupt_and_oversized_are_invalid_not_io() {
    let dir = private_tempdir();
    let path = dir.path().join("session.json");
    let store = FileStore::new(&path);
    store.save(&session()).unwrap();
    for bytes in [b"not json".to_vec(), vec![b'x'; (1 << 20) + 1]] {
        std::fs::write(&path, bytes).unwrap();
        assert!(matches!(
            store.load("synthetic-id"),
            Err(SessionStoreError::Invalid(_))
        ));
    }
}
#[test]
fn file_store_loads_a_valid_document_at_the_one_mib_limit() {
    let dir = private_tempdir();
    let path = dir.path().join("session.json");
    let store = FileStore::new(&path);
    store.save(&session()).unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.resize(1024 * 1024, b' '); // JSON permits trailing whitespace.
    std::fs::write(&path, bytes).unwrap();
    let restored = store.load("synthetic-id").unwrap().unwrap();
    assert_eq!(restored.allowed.name_prefix.as_deref(), Some("prefix/"));
}

#[test]
fn file_store_saves_a_document_at_the_one_mib_limit() {
    let dir = private_tempdir();
    let path = dir.path().join("session.json");
    let store = FileStore::new(&path);
    let mut saved = session();
    store.save(&saved).unwrap();
    let remaining = (1 << 20) - std::fs::metadata(&path).unwrap().len() as usize;
    saved
        .authorization_token
        .extend(std::iter::repeat_n('x', remaining));
    store.save(&saved).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 1 << 20);
    assert_eq!(
        store
            .load("synthetic-id")
            .unwrap()
            .unwrap()
            .authorization_token
            .len(),
        saved.authorization_token.len()
    );
}

#[test]
fn oversized_save_preserves_previous_bytes() {
    let dir = private_tempdir();
    let path = dir.path().join("session.json");
    let store = FileStore::new(&path);
    store.save(&session()).unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut huge = session();
    huge.authorization_token = "x".repeat((1 << 20) + 1);
    assert!(store.save(&huge).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
}
#[cfg(unix)]
#[test]
fn loose_permissions_are_errors_and_not_repaired() {
    use std::os::unix::fs::PermissionsExt;
    let dir = private_tempdir();
    let path = dir.path().join("session.json");
    let store = FileStore::new(&path);
    store.save(&session()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        store.load("synthetic-id"),
        Err(SessionStoreError::Io(_))
    ));
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o644
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(
        store.save(&session()),
        Err(SessionStoreError::Io(_))
    ));
    assert_eq!(
        std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
        0o755
    );
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
}
#[tokio::test]
async fn restart_reuses_and_never_persists_application_key() {
    let dir = private_tempdir();
    let path = dir.path().join("nested").join("session.json");
    let store = Arc::new(FileStore::new(&path));
    let first = Simulator::new();
    Client::new(
        "synthetic-id",
        "synthetic-application-key",
        ClientOptions::new()
            .with_transport(Arc::new(first.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host()
            .with_session_store(store.clone()),
    )
    .await
    .unwrap();
    assert_eq!(first.calls().get("b2_authorize_account"), Some(&1));
    let cached = store.load("synthetic-id").unwrap().unwrap();
    assert_eq!(
        cached.application_key_hash.as_deref(),
        Some("b78f15ff47cbe38fa4c17b8a0b7e2c13db42b6df5a2e0e5e8277d073b9229481")
    );
    assert!(
        !String::from_utf8_lossy(&std::fs::read(&path).unwrap())
            .contains("synthetic-application-key")
    );
    let second = Simulator::new();
    Client::new(
        "synthetic-id",
        "synthetic-application-key",
        ClientOptions::new()
            .with_transport(Arc::new(second.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host()
            .with_session_store(store),
    )
    .await
    .unwrap();
    assert!(!second.calls().contains_key("b2_authorize_account"));
}
#[tokio::test]
async fn different_application_key_with_same_id_reauthorizes() {
    let dir = private_tempdir();
    let store = Arc::new(FileStore::new(dir.path().join("session.json")));
    let first = Simulator::new();
    Client::new(
        "synthetic-id",
        "first-application-key",
        ClientOptions::new()
            .with_transport(Arc::new(first.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host()
            .with_session_store(store.clone()),
    )
    .await
    .unwrap();
    assert_eq!(first.calls().get("b2_authorize_account"), Some(&1));

    let second = Simulator::new();
    Client::new(
        "synthetic-id",
        "different-application-key",
        ClientOptions::new()
            .with_transport(Arc::new(second.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host()
            .with_session_store(store),
    )
    .await
    .unwrap();
    assert_eq!(second.calls().get("b2_authorize_account"), Some(&1));
}
#[tokio::test]
#[cfg(unix)]
async fn loose_parent_fails_without_authorizing() {
    use std::os::unix::fs::PermissionsExt;
    let dir = private_tempdir();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let sim = Simulator::new();
    let result = Client::new(
        "synthetic-id",
        "synthetic-application-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host()
            .with_session_store(Arc::new(FileStore::new(dir.path().join("session.json")))),
    )
    .await;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let err = result.unwrap_err();
    assert_eq!(err.kind(), b2_sdk::ErrorKind::SessionStore);
    assert!(
        std::error::Error::source(&err)
            .unwrap()
            .downcast_ref::<SessionStoreError>()
            .is_some()
    );
    assert!(!sim.calls().contains_key("b2_authorize_account"));
}

#[cfg(unix)]
#[test]
fn predictable_temp_symlink_is_never_followed() {
    use std::os::unix::fs::symlink;
    let dir = private_tempdir();
    let target = dir.path().join("unrelated");
    std::fs::write(&target, b"keep").unwrap();
    let path = dir.path().join("session.json");
    symlink(&target, path.with_extension("tmp")).unwrap();
    let store = FileStore::new(&path);
    store.save(&session()).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"keep");
}
#[tokio::test]
async fn cached_tampered_api_host_is_not_used() {
    use b2_sdk::transport::{BoxFuture, HttpTransport, TransportError};
    use bytes::Bytes;
    use http::{Request, Response};
    use std::sync::Mutex;
    #[derive(Debug, Default)]
    struct Mock {
        hosts: Mutex<Vec<String>>,
    }
    impl HttpTransport for Mock {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.hosts
                .lock()
                .unwrap()
                .push(req.uri().host().unwrap().to_owned());
            let body = if req.uri().path().ends_with("b2_authorize_account") {
                Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))
            } else {
                Bytes::from_static(b"{}")
            };
            Box::pin(async move { Ok(Response::new(body)) })
        }
    }
    let mut cached_session = session();
    // SHA-256 of the key supplied to Client::new below.
    cached_session.application_key_hash =
        Some("b78f15ff47cbe38fa4c17b8a0b7e2c13db42b6df5a2e0e5e8277d073b9229481".into());
    {
        let dir = private_tempdir();
        let store = Arc::new(FileStore::new(dir.path().join("session.json")));
        store.save(&cached_session).unwrap();
        let mock = Arc::new(Mock::default());
        let client = Client::new(
            "synthetic-id",
            "synthetic-application-key",
            ClientOptions::new()
                .with_transport(mock.clone())
                .with_session_store(store),
        )
        .await
        .unwrap();
        client
            .post_json("b2_list_buckets", Bytes::from_static(b"{}"))
            .await
            .unwrap();
        assert_eq!(
            mock.hosts.lock().unwrap().len(),
            1,
            "valid strict-policy cache should skip authorization"
        );
    }
    for field in ["api", "download", "s3"] {
        let dir = private_tempdir();
        let path = dir.path().join("session.json");
        let store = Arc::new(FileStore::new(&path));
        let mut tampered = cached_session.clone();
        match field {
            "api" => tampered.api_url = "https://attacker.invalid".into(),
            "download" => tampered.download_url = "https://attacker.invalid".into(),
            _ => tampered.s3_api_url = "https://attacker.invalid".into(),
        }
        store.save(&tampered).unwrap();
        let mock = Arc::new(Mock::default());
        let client = Client::new(
            "synthetic-id",
            "synthetic-application-key",
            ClientOptions::new()
                .with_transport(mock.clone())
                .with_session_store(store),
        )
        .await
        .unwrap();
        client
            .post_json("b2_list_buckets", Bytes::from_static(b"{}"))
            .await
            .unwrap();
        let hosts = mock.hosts.lock().unwrap();
        assert_eq!(
            hosts.len(),
            2,
            "{field} endpoint must trigger reauthorization"
        );
        assert!(hosts.iter().all(|host| host.ends_with("backblazeb2.com")));
    }
}
#[test]
fn clear_removes_file_and_is_idempotent() {
    let dir = private_tempdir();
    let path = dir.path().join("session.json");
    let store = FileStore::new(&path);
    store.save(&session()).unwrap();
    store.clear("synthetic-id").unwrap();
    assert!(!path.exists());
    store.clear("synthetic-id").unwrap();
}

#[tokio::test]
async fn expired_token_clears_before_authorize_and_saves_after() {
    use b2_sdk::transport::ScriptedFailure;
    use std::sync::Mutex;
    #[derive(Debug, Default)]
    struct Recording {
        events: Mutex<Vec<&'static str>>,
    }
    impl SessionStore for Recording {
        fn load(&self, _id: &str) -> Result<Option<StoredSession>, SessionStoreError> {
            self.events.lock().unwrap().push("load");
            Ok(None)
        }
        fn save(&self, _session: &StoredSession) -> Result<(), SessionStoreError> {
            self.events.lock().unwrap().push("save");
            Ok(())
        }
        fn clear(&self, _id: &str) -> Result<(), SessionStoreError> {
            self.events.lock().unwrap().push("clear");
            Ok(())
        }
    }
    let store = Arc::new(Recording::default());
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_list_buckets",
        1,
        401,
        "expired_auth_token",
        "expired",
    )]);
    let client = Client::new(
        "synthetic-id",
        "synthetic-application-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host()
            .with_session_store(store.clone()),
    )
    .await
    .unwrap();
    client
        .post_json("b2_list_buckets", bytes::Bytes::from_static(b"{}"))
        .await
        .unwrap();
    assert_eq!(
        *store.events.lock().unwrap(),
        vec!["load", "save", "clear", "save"]
    );
    assert_eq!(sim.calls().get("b2_authorize_account"), Some(&2));
}

#[test]
fn versioned_document_matches_independent_fixture() {
    let dir = private_tempdir();
    let path = dir.path().join("session.json");
    let store = FileStore::new(&path);
    store.save(&session()).unwrap();
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/v4/stored_session_v1.json")).unwrap();
    let actual: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(actual, expected);
    std::fs::write(&path, include_bytes!("fixtures/v4/stored_session_v1.json")).unwrap();
    let restored = store.load("synthetic-id").unwrap().unwrap();
    assert_eq!(restored.allowed.name_prefix.as_deref(), Some("prefix/"));
}
#[test]
fn separate_store_instances_never_write_torn_documents() {
    let dir = private_tempdir();
    let path = dir.path().join("session.json");
    let first = Arc::new(FileStore::new(&path));
    let second = Arc::new(FileStore::new(&path));
    first.save(&session()).unwrap();
    let workers: Vec<_> = [first, second]
        .into_iter()
        .map(|store| {
            std::thread::spawn(move || {
                for _ in 0..60 {
                    store.save(&session()).unwrap();
                    assert!(store.load("synthetic-id").unwrap().is_some());
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
}
#[tokio::test]
async fn refresh_save_failure_keeps_new_in_memory_session() {
    use b2_sdk::transport::{BoxFuture, HttpTransport, TransportError};
    use bytes::Bytes;
    use http::{Request, Response};
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug, Default)]
    struct FailingStore {
        saves: AtomicUsize,
    }
    impl SessionStore for FailingStore {
        fn load(&self, _: &str) -> Result<Option<StoredSession>, SessionStoreError> {
            Ok(None)
        }
        fn save(&self, _: &StoredSession) -> Result<(), SessionStoreError> {
            if self.saves.fetch_add(1, Ordering::SeqCst) > 0 {
                Err(SessionStoreError::Io(std::io::Error::other(
                    "synthetic write failure",
                )))
            } else {
                Ok(())
            }
        }
        fn clear(&self, _: &str) -> Result<(), SessionStoreError> {
            Ok(())
        }
    }
    #[derive(Debug, Default)]
    struct RotatingTokens {
        authorizations: AtomicUsize,
    }
    impl HttpTransport for RotatingTokens {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let response = if request.uri().path().ends_with("b2_authorize_account") {
                let number = self.authorizations.fetch_add(1, Ordering::SeqCst) + 1;
                let mut body: serde_json::Value = serde_json::from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))
                .unwrap();
                body["authorizationToken"] = format!("token-{number}").into();
                Response::new(Bytes::from(body.to_string()))
            } else if request
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                == Some("token-2")
            {
                Response::new(Bytes::from_static(b"{}"))
            } else {
                Response::builder()
                    .status(401)
                    .body(Bytes::from_static(
                        br#"{"code":"expired_auth_token","message":"expired"}"#,
                    ))
                    .unwrap()
            };
            Box::pin(async move { Ok(response) })
        }
    }

    let store = Arc::new(FailingStore::default());
    let transport = Arc::new(RotatingTokens::default());
    let client = Client::new(
        "synthetic-id",
        "synthetic-application-key",
        ClientOptions::new()
            .with_transport(transport.clone())
            .with_session_store(store),
    )
    .await
    .unwrap();
    client
        .post_json("b2_list_buckets", bytes::Bytes::from_static(b"{}"))
        .await
        .unwrap();
    let warnings = client.take_persistence_warnings();
    assert_eq!(warnings.warnings.len(), 1);
    assert_eq!(
        warnings.warnings[0].operation,
        b2_sdk::PersistenceOperation::Save
    );
    assert!(std::error::Error::source(&warnings.warnings[0].error).is_some());
    client
        .post_json("b2_list_buckets", bytes::Bytes::from_static(b"{}"))
        .await
        .unwrap();
    assert_eq!(transport.authorizations.load(Ordering::SeqCst), 2);
}

#[cfg(unix)]
#[test]
fn stored_session_symlink_is_not_followed() {
    use std::os::unix::fs::symlink;
    let dir = private_tempdir();
    let original = dir.path().join("original.json");
    FileStore::new(&original).save(&session()).unwrap();
    let alias = dir.path().join("alias.json");
    symlink(&original, &alias).unwrap();
    assert!(matches!(
        FileStore::new(alias).load("synthetic-id"),
        Err(SessionStoreError::Io(_))
    ));
}
#[tokio::test]
async fn incomplete_or_unsupported_document_reauthorizes() {
    let dir = private_tempdir();
    let path = dir.path().join("session.json");
    let store = Arc::new(FileStore::new(&path));
    for field in ["version", "token", "part-size"] {
        store.save(&session()).unwrap();
        let mut data: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        match field {
            "version" => data["version"] = 2.into(),
            "token" => data["authorizationToken"] = "".into(),
            _ => data["recommendedPartSize"] = 0.into(),
        }
        std::fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
        let sim = Simulator::new();
        Client::new(
            "synthetic-id",
            "synthetic-application-key",
            ClientOptions::new()
                .with_transport(Arc::new(sim.clone()))
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host()
                .with_session_store(store.clone()),
        )
        .await
        .unwrap();
        assert_eq!(sim.calls().get("b2_authorize_account"), Some(&1), "{field}");
    }
}
#[tokio::test]
async fn clear_failure_is_reported_but_reauthorization_succeeds() {
    use b2_sdk::transport::ScriptedFailure;
    #[derive(Debug)]
    struct FailingClear;
    impl SessionStore for FailingClear {
        fn load(&self, _: &str) -> Result<Option<StoredSession>, SessionStoreError> {
            Ok(None)
        }
        fn save(&self, _: &StoredSession) -> Result<(), SessionStoreError> {
            Ok(())
        }
        fn clear(&self, _: &str) -> Result<(), SessionStoreError> {
            Err(SessionStoreError::Io(std::io::Error::other(
                "synthetic clear failure",
            )))
        }
    }
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_list_buckets",
        1,
        401,
        "expired_auth_token",
        "expired",
    )]);
    let client = Client::new(
        "synthetic-id",
        "synthetic-application-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host()
            .with_session_store(Arc::new(FailingClear)),
    )
    .await
    .unwrap();
    client
        .post_json("b2_list_buckets", bytes::Bytes::from_static(b"{}"))
        .await
        .unwrap();
    let warnings = client.take_persistence_warnings();
    assert_eq!(warnings.warnings.len(), 1);
    assert_eq!(
        warnings.warnings[0].operation,
        b2_sdk::PersistenceOperation::Clear
    );
    assert!(std::error::Error::source(&warnings.warnings[0].error).is_some());
    assert_eq!(sim.calls().get("b2_authorize_account"), Some(&2));
}

#[tokio::test]
async fn custom_store_wrong_key_id_forces_reauthorization() {
    #[derive(Debug)]
    struct WrongKeyStore;
    impl SessionStore for WrongKeyStore {
        fn load(&self, _: &str) -> Result<Option<StoredSession>, SessionStoreError> {
            Ok(Some(session()))
        }
        fn save(&self, _: &StoredSession) -> Result<(), SessionStoreError> {
            Ok(())
        }
        fn clear(&self, _: &str) -> Result<(), SessionStoreError> {
            Ok(())
        }
    }
    let sim = Simulator::new();
    Client::new(
        "different-key-id",
        "synthetic-application-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host()
            .with_session_store(Arc::new(WrongKeyStore)),
    )
    .await
    .unwrap();
    assert_eq!(sim.calls().get("b2_authorize_account"), Some(&1));
}
#[tokio::test]
async fn malformed_cached_token_forces_reauthorization() {
    let dir = private_tempdir();
    let path = dir.path().join("session.json");
    let store = Arc::new(FileStore::new(path));
    let mut invalid = session();
    invalid.authorization_token = "invalid\nheader".into();
    store.save(&invalid).unwrap();
    let sim = Simulator::new();
    Client::new(
        "synthetic-id",
        "synthetic-application-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host()
            .with_session_store(store),
    )
    .await
    .unwrap();
    assert_eq!(sim.calls().get("b2_authorize_account"), Some(&1));
}

#[cfg(unix)]
#[test]
fn fifo_cache_path_cannot_stall_load() {
    let dir = private_tempdir();
    let path = dir.path().join("session.json");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = FileStore::new(path).load("synthetic-id");
        let _ = send.send(result);
    });
    let result = recv
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("cache load stalled on a FIFO");
    assert!(matches!(result, Err(SessionStoreError::Io(_))));
}

#[test]
fn clearing_a_different_key_keeps_the_cached_session() {
    let dir = private_tempdir();
    let path = dir.path().join("session.json");
    let store = FileStore::new(&path);
    store.save(&session()).unwrap();
    store.clear("different-id").unwrap();
    assert!(path.is_file());
    assert!(store.load("synthetic-id").unwrap().is_some());
}
#[test]
fn public_file_session_store_alias_is_constructible() {
    let dir = private_tempdir();
    let store = b2_sdk::FileSessionStore::new(dir.path().join("session.json"));
    assert!(store.load("synthetic-id").unwrap().is_none());
}
#[test]
fn session_store_breaking_change_has_migration_notice() {
    let changelog = include_str!("../CHANGELOG.md");
    assert!(
        changelog.lines().any(|line| {
            ["**Breaking:**", "load", "save", "clear", "I/O"]
                .iter()
                .all(|m| line.contains(m))
        }),
        "missing migration notice"
    );
}

#[test]
fn clearing_unidentifiable_cache_preserves_it_but_loose_file_is_error() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let dir = private_tempdir();
    let path = dir.path().join("session.json");
    let store = FileStore::new(&path);
    for bytes in [b"invalid json".to_vec(), vec![b'x'; (1 << 20) + 1]] {
        store.save(&session()).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        store.clear("synthetic-id").unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bytes,
            "unknown key must not be deleted"
        );
    }
    #[cfg(unix)]
    {
        store.save(&session()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(
            store.clear("synthetic-id"),
            Err(SessionStoreError::Io(_))
        ));
        assert!(path.exists());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}
#[tokio::test]
async fn refresh_recovers_when_real_file_store_becomes_corrupt() {
    use b2_sdk::transport::ScriptedFailure;
    let dir = private_tempdir();
    let path = dir.path().join("session.json");
    let store = Arc::new(FileStore::new(&path));
    let sim = Simulator::new().with_failures(vec![ScriptedFailure::new(
        "b2_list_buckets",
        1,
        401,
        "expired_auth_token",
        "expired",
    )]);
    let client = Client::new(
        "synthetic-id",
        "synthetic-application-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host()
            .with_session_store(store.clone()),
    )
    .await
    .unwrap();
    std::fs::write(&path, b"invalid json").unwrap();
    client
        .post_json("b2_list_buckets", bytes::Bytes::from_static(b"{}"))
        .await
        .unwrap();
    assert_eq!(sim.calls().get("b2_authorize_account"), Some(&2));
    assert!(store.load("synthetic-id").unwrap().is_some());
}

#[test]
fn file_store_mode_migration_is_explicit() {
    let changelog = include_str!("../CHANGELOG.md");
    assert!(
        changelog.lines().any(|line| {
            [
                "**Breaking:**",
                "0700",
                "0600",
                "construction",
                "refresh",
                "warnings",
            ]
            .iter()
            .all(|m| line.contains(m))
        }),
        "missing migration notice"
    );
    let docs = include_str!("../src/auth/store.rs");
    assert!(docs.contains("dedicated private directory"));
    assert!(docs.contains("does not change existing permissions"));
    assert!(docs.contains("FileStore::new is infallible and does not access the filesystem"));
    assert!(docs.contains("Client::new or the first direct store operation"));
    assert!(docs.contains("cc4052204b1728ced3f93c9e512083383f984058"));
}

#[test]
fn memory_cache_matches_keys_and_clears_only_the_selected_entry() {
    let cache = InMemoryStore::new();
    let first = session();
    let mut second = first.clone();
    second.application_key_id = "second".into();
    second.authorization_token = "second-token".into();
    assert!(cache.load(&first.application_key_id).unwrap().is_none());
    cache.save(&first).unwrap();
    cache.save(&second).unwrap();
    assert_eq!(
        cache
            .load(&first.application_key_id)
            .unwrap()
            .unwrap()
            .authorization_token,
        first.authorization_token
    );
    cache.clear(&first.application_key_id).unwrap();
    assert!(cache.load(&first.application_key_id).unwrap().is_none());
    assert_eq!(
        cache
            .load(&second.application_key_id)
            .unwrap()
            .unwrap()
            .authorization_token,
        second.authorization_token
    );
}

#[test]
fn cache_error_formatting_and_sources_distinguish_invalid_data_from_io() {
    use std::error::Error as _;
    let invalid = SessionStoreError::Invalid("internal error detail".into());
    assert_eq!(invalid.to_string(), "invalid stored session");
    assert!(invalid.source().is_none());
    let io = SessionStoreError::from(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "cache unreadable",
    ));
    assert_eq!(io.to_string(), "session store I/O: cache unreadable");
    assert_eq!(
        io.source()
            .unwrap()
            .downcast_ref::<std::io::Error>()
            .unwrap()
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );
}

#[cfg(unix)]
#[test]
fn file_store_fails_when_target_or_parent_is_not_a_regular_cache_path() {
    use std::error::Error as _;
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = private_tempdir();
    let target = dir.path().join("directory");
    std::fs::create_dir(&target).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    let store = FileStore::new(&target);
    let load = store.load("synthetic-id").unwrap_err();
    let save = store.save(&session()).unwrap_err();
    for error in [load, save] {
        assert_eq!(
            error
                .source()
                .unwrap()
                .downcast_ref::<std::io::Error>()
                .unwrap()
                .kind(),
            std::io::ErrorKind::InvalidInput
        );
    }
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
    let regular = dir.path().join("regular");
    std::fs::write(&regular, b"contents remain unchanged").unwrap();
    let invalid_parent = FileStore::new(regular.join("cache"));
    let load = invalid_parent.load("synthetic-id").unwrap_err();
    assert_eq!(
        load.source()
            .unwrap()
            .downcast_ref::<std::io::Error>()
            .unwrap()
            .kind(),
        std::io::ErrorKind::InvalidInput,
    );
    let child = FileStore::new(regular.join("nested/cache"));
    assert!(child.save(&session()).is_err());
    assert_eq!(
        std::fs::read(&regular).unwrap(),
        b"contents remain unchanged"
    );

    let loop_path = dir.path().join("loop");
    symlink("loop", &loop_path).unwrap();
    let loop_store = FileStore::new(loop_path.join("cache"));
    let expected = std::fs::metadata(loop_path).unwrap_err().kind();
    for error in [
        loop_store.load("synthetic-id").unwrap_err(),
        loop_store.save(&session()).unwrap_err(),
    ] {
        assert_eq!(
            error
                .source()
                .unwrap()
                .downcast_ref::<std::io::Error>()
                .unwrap()
                .kind(),
            expected
        );
    }
}
