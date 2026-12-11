#![cfg(feature = "unstable-data-plane")]
use b2_sdk::auth::{SessionStore, SessionStoreError, StoredSession};
use b2_sdk::transport::{BoxFuture, HttpTransport, TransportError};
use b2_sdk::{Client, ClientOptions, PersistenceOperation};
use bytes::Bytes;
use http::{Request, Response};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Debug)]
struct FailingStore {
    clear_fails: bool,
    save_fails_after_initial: bool,
    saves: AtomicUsize,
}
impl SessionStore for FailingStore {
    fn load(&self, _: &str) -> Result<Option<StoredSession>, SessionStoreError> {
        Ok(None)
    }
    fn save(&self, _: &StoredSession) -> Result<(), SessionStoreError> {
        if self.saves.fetch_add(1, Ordering::SeqCst) > 0 && self.save_fails_after_initial {
            Err(SessionStoreError::Io(std::io::Error::other(
                "synthetic save failure",
            )))
        } else {
            Ok(())
        }
    }
    fn clear(&self, _: &str) -> Result<(), SessionStoreError> {
        if self.clear_fails {
            Err(SessionStoreError::Io(std::io::Error::other(
                "synthetic clear failure",
            )))
        } else {
            Ok(())
        }
    }
}
#[derive(Debug, Default)]
struct RotatingTokens {
    auths: AtomicUsize,
    requests: AtomicUsize,
}
impl HttpTransport for RotatingTokens {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let response = if request.uri().path().ends_with("b2_authorize_account") {
            let number = self.auths.fetch_add(1, Ordering::SeqCst) + 1;
            let mut fixture: serde_json::Value = serde_json::from_slice(include_bytes!(
                "../src/transport/fixtures/authorize_account_master.json"
            ))
            .unwrap();
            fixture["authorizationToken"] = format!("test-session-token-{number}").into();
            Response::new(Bytes::from(fixture.to_string()))
        } else {
            self.requests.fetch_add(1, Ordering::SeqCst);
            if request.headers().get("authorization").unwrap() == "test-session-token-2" {
                Response::new(Bytes::from_static(b"{}"))
            } else {
                Response::builder()
                    .status(401)
                    .body(Bytes::from_static(
                        br#"{"code":"expired_auth_token","message":"expired"}"#,
                    ))
                    .unwrap()
            }
        };
        Box::pin(async move { Ok(response) })
    }
}
async fn setup(clear_fails: bool, save_fails_after_initial: bool) -> (Client, Arc<RotatingTokens>) {
    let transport = Arc::new(RotatingTokens::default());
    let store = Arc::new(FailingStore {
        clear_fails,
        save_fails_after_initial,
        saves: AtomicUsize::new(0),
    });
    let client = Client::new(
        "synthetic-id",
        "synthetic-key",
        ClientOptions::new()
            .with_transport(transport.clone())
            .with_session_store(store),
    )
    .await
    .unwrap();
    (client, transport)
}
async fn run(clear: bool, save: bool) {
    let (client, transport) = setup(clear, save).await;
    let clone = client.clone();
    let response = client
        .post_json("b2_list_buckets", Bytes::from_static(b"{}"))
        .await
        .unwrap();
    assert!(
        response.status().is_success(),
        "the original operation retries with the new session"
    );
    assert_eq!(transport.auths.load(Ordering::SeqCst), 2);
    assert_eq!(transport.requests.load(Ordering::SeqCst), 2);
    let drained = clone.take_persistence_warnings();
    let mut expected = Vec::new();
    if clear {
        expected.push(PersistenceOperation::Clear);
    }
    if save {
        expected.push(PersistenceOperation::Save);
    }
    assert_eq!(
        drained
            .warnings
            .iter()
            .map(|w| w.operation)
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(drained.dropped, 0);
    for warning in &drained.warnings {
        let rendered = format!("{:?} {}", warning.error, warning.error);
        assert!(!rendered.contains("test-session-token"));
        assert_eq!(warning.error.kind(), b2_sdk::ErrorKind::SessionStore);
        let cause = std::error::Error::source(&warning.error)
            .and_then(|cause| cause.downcast_ref::<SessionStoreError>())
            .expect("the original store error is retained");
        let expected = match warning.operation {
            PersistenceOperation::Clear => "synthetic clear failure",
            PersistenceOperation::Save => "synthetic save failure",
            _ => panic!("unexpected operation"),
        };
        assert!(cause.to_string().contains(expected));
    }
    assert!(client.take_persistence_warnings().warnings.is_empty());
}
#[tokio::test]
async fn clear_failure_is_reported_without_blocking_refresh() {
    run(true, false).await;
}
#[tokio::test]
async fn save_failure_is_reported_without_blocking_refresh() {
    run(false, true).await;
}
#[tokio::test]
async fn both_failures_are_reported_in_order_across_clones() {
    run(true, true).await;
}
#[tokio::test]
async fn successful_refresh_has_no_warnings() {
    run(false, false).await;
}

#[derive(Debug)]
struct BlockingStore {
    phase: PersistenceOperation,
    saves: AtomicUsize,
    entered: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}
impl BlockingStore {
    fn block_and_fail(&self) -> Result<(), SessionStoreError> {
        self.entered
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .send(())
            .unwrap();
        self.release.lock().unwrap().recv().unwrap();
        Err(SessionStoreError::Io(std::io::Error::other(
            "delayed failure",
        )))
    }
}
impl SessionStore for BlockingStore {
    fn load(&self, _: &str) -> Result<Option<StoredSession>, SessionStoreError> {
        Ok(None)
    }
    fn save(&self, _: &StoredSession) -> Result<(), SessionStoreError> {
        if self.saves.fetch_add(1, Ordering::SeqCst) > 0 && self.phase == PersistenceOperation::Save
        {
            self.block_and_fail()
        } else {
            Ok(())
        }
    }
    fn clear(&self, _: &str) -> Result<(), SessionStoreError> {
        if self.phase == PersistenceOperation::Clear {
            self.block_and_fail()
        } else {
            Ok(())
        }
    }
}
async fn dropped_operation_still_records_blocking_failure(phase: PersistenceOperation) {
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let store = Arc::new(BlockingStore {
        phase,
        saves: AtomicUsize::new(0),
        entered: std::sync::Mutex::new(Some(entered_tx)),
        release: std::sync::Mutex::new(release_rx),
    });
    let client = Client::new(
        "synthetic-id",
        "synthetic-key",
        ClientOptions::new()
            .with_transport(Arc::new(RotatingTokens::default()))
            .with_session_store(store),
    )
    .await
    .unwrap();
    let worker = {
        let client = client.clone();
        tokio::spawn(async move {
            client
                .post_json("b2_list_buckets", Bytes::from_static(b"{}"))
                .await
        })
    };
    tokio::time::timeout(std::time::Duration::from_secs(2), entered_rx)
        .await
        .unwrap()
        .unwrap();
    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
    release_tx.send(()).unwrap();
    let report = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let report = client.take_persistence_warnings();
            if !report.warnings.is_empty() {
                break report;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("detached blocking failure must remain observable");
    assert_eq!(report.warnings.len(), 1);
    assert_eq!(report.warnings[0].operation, phase);
    assert!(std::error::Error::source(&report.warnings[0].error).is_some());
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_clear_still_records_failure() {
    dropped_operation_still_records_blocking_failure(PersistenceOperation::Clear).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_save_still_records_failure() {
    dropped_operation_still_records_blocking_failure(PersistenceOperation::Save).await;
}

#[derive(Debug, Default)]
struct FailReauthorize {
    auths: AtomicUsize,
}
impl HttpTransport for FailReauthorize {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let response = if request.uri().path().ends_with("b2_authorize_account") {
            if self.auths.fetch_add(1, Ordering::SeqCst) == 0 {
                Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                )))
            } else {
                Response::builder()
                    .status(403)
                    .body(Bytes::from_static(
                        br#"{"code":"unauthorized","message":"denied"}"#,
                    ))
                    .unwrap()
            }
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
#[tokio::test]
async fn authorization_failure_does_not_hide_clear_warning() {
    let transport = Arc::new(FailReauthorize::default());
    let store = Arc::new(FailingStore {
        clear_fails: true,
        save_fails_after_initial: false,
        saves: AtomicUsize::new(0),
    });
    let client = Client::new(
        "synthetic-id",
        "synthetic-key",
        ClientOptions::new()
            .with_transport(transport.clone())
            .with_session_store(store),
    )
    .await
    .unwrap();
    let error = client
        .post_json("b2_list_buckets", Bytes::from_static(b"{}"))
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(403));
    assert_eq!(transport.auths.load(Ordering::SeqCst), 2);
    let warnings = client.take_persistence_warnings();
    assert_eq!(warnings.warnings.len(), 1);
    assert_eq!(warnings.warnings[0].operation, PersistenceOperation::Clear);
}

#[derive(Debug)]
struct PanicStore {
    phase: PersistenceOperation,
    saves: AtomicUsize,
}
impl SessionStore for PanicStore {
    fn load(&self, _: &str) -> Result<Option<StoredSession>, SessionStoreError> {
        Ok(None)
    }
    fn save(&self, _: &StoredSession) -> Result<(), SessionStoreError> {
        if self.saves.fetch_add(1, Ordering::SeqCst) > 0 && self.phase == PersistenceOperation::Save
        {
            panic!("synthetic save panic");
        }
        Ok(())
    }
    fn clear(&self, _: &str) -> Result<(), SessionStoreError> {
        if self.phase == PersistenceOperation::Clear {
            panic!("synthetic clear panic");
        }
        Ok(())
    }
}
#[tokio::test]
async fn panicking_store_is_a_nonfatal_warning() {
    for phase in [PersistenceOperation::Clear, PersistenceOperation::Save] {
        let transport = Arc::new(RotatingTokens::default());
        let store = Arc::new(PanicStore {
            phase,
            saves: AtomicUsize::new(0),
        });
        let client = Client::new(
            "synthetic-id",
            "synthetic-key",
            ClientOptions::new()
                .with_transport(transport)
                .with_session_store(store),
        )
        .await
        .unwrap();
        let response = client
            .post_json("b2_list_buckets", Bytes::from_static(b"{}"))
            .await
            .unwrap();
        assert!(response.status().is_success());
        let warnings = client.take_persistence_warnings();
        assert_eq!(warnings.warnings.len(), 1);
        assert_eq!(warnings.warnings[0].operation, phase);
        assert_eq!(
            warnings.warnings[0].error.kind(),
            b2_sdk::ErrorKind::SessionStore
        );
    }
}

#[cfg(feature = "simulator")]
#[tokio::test]
async fn repeated_refresh_failures_are_reported_after_each_drain() {
    use b2_sdk::transport::{ScriptedFailure, Simulator};
    let sim = Simulator::new().with_failures(vec![
        ScriptedFailure::new("b2_list_buckets", 1, 401, "expired_auth_token", "expired"),
        ScriptedFailure::new("b2_list_buckets", 3, 401, "expired_auth_token", "expired"),
    ]);
    let store = Arc::new(FailingStore {
        clear_fails: true,
        save_fails_after_initial: true,
        saves: AtomicUsize::new(0),
    });
    let client = Client::new(
        "synthetic-id",
        "synthetic-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host()
            .with_session_store(store),
    )
    .await
    .unwrap();
    for refresh in 1..=2 {
        let response = client
            .post_json("b2_list_buckets", Bytes::from_static(b"{}"))
            .await
            .unwrap();
        assert!(response.status().is_success());
        let report = client.take_persistence_warnings();
        assert_eq!(
            report
                .warnings
                .iter()
                .map(|w| w.operation)
                .collect::<Vec<_>>(),
            [PersistenceOperation::Clear, PersistenceOperation::Save]
        );
        assert_eq!(report.dropped, 0);
        assert_eq!(
            sim.calls().get("b2_authorize_account"),
            Some(&(refresh + 1))
        );
        assert!(client.take_persistence_warnings().warnings.is_empty());
    }
}
