#![cfg(feature = "unstable-data-plane")]
use b2_sdk::files::delete::BypassGovernance;
use b2_sdk::files::retention::{FileRetentionState, UpdateRetentionOptions};
use b2_sdk::transport::{BoxFuture, HttpTransport, TransportError};
use b2_sdk::types::FileId;
use b2_sdk::{Client, ClientOptions};
use bytes::Bytes;
use http::{Request, Response};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
#[derive(Debug, Default)]
struct Mock {
    calls: Mutex<Vec<(String, Value)>>,
    replies: Mutex<VecDeque<(u16, Value)>>,
    auth: Mutex<usize>,
}
impl HttpTransport for Mock {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let path = request.uri().path().to_owned();
        if path.ends_with("b2_authorize_account") {
            *self.auth.lock().unwrap() += 1;
            return Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            });
        }
        self.calls
            .lock()
            .unwrap()
            .push((path, serde_json::from_slice(request.body()).unwrap()));
        let (status, body) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected request");
        Box::pin(async move {
            Ok(Response::builder()
                .status(status)
                .body(Bytes::from(body.to_string()))
                .unwrap())
        })
    }
}
async fn setup(script: Vec<(u16, Value)>) -> (Client, Arc<Mock>) {
    let mock = Arc::new(Mock {
        replies: Mutex::new(script.into()),
        ..Default::default()
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    (client, mock)
}
fn id() -> FileId {
    FileId::new("version-id").unwrap()
}
fn reply() -> Value {
    json!({"fileId":"version-id","fileName":"name","fileRetention":{"mode":null,"retainUntilTimestamp":null}})
}
#[tokio::test]
async fn retention_bypass_is_explicit_and_idempotent() {
    let (client, mock) = setup(vec![(200, reply()), (200, reply())]).await;
    let options = UpdateRetentionOptions::default().with_bypass_governance(BypassGovernance);
    let result = client
        .files()
        .update_retention(&id(), "name", None, options.clone())
        .await
        .unwrap();
    assert_eq!(result.retention, FileRetentionState::Unset);
    client
        .files()
        .update_retention(
            &id(),
            "name",
            None,
            options.with_bypass_governance(BypassGovernance),
        )
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    for (_, body) in calls.iter() {
        assert_eq!(body["bypassGovernance"], true);
        assert_eq!(
            body["fileRetention"],
            json!({"mode":null,"retainUntilTimestamp":null})
        );
    }
}
#[tokio::test(start_paused = true)]
async fn bypass_refusal_is_not_retried_or_rewritten() {
    // Synthetic compliance/legal-hold cases; live refusal codes are not established (#51).
    for status in [401, 403] {
        let (client, mock) = setup(vec![(
            status,
            json!({"code":"access_denied","message":"refused"}),
        )])
        .await;
        let err = client
            .files()
            .update_retention(
                &id(),
                "name",
                None,
                UpdateRetentionOptions::default().with_bypass_governance(BypassGovernance),
            )
            .await
            .unwrap_err();
        assert_eq!(
            (err.status(), err.b2_code()),
            (Some(status), Some("access_denied"))
        );
        assert!(!err.is_retryable());
        assert_eq!(*mock.auth.lock().unwrap(), 1);
        let calls = mock.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1["bypassGovernance"], true);
    }
}
#[tokio::test(start_paused = true)]
async fn bypass_refresh_keeps_flag() {
    let (client, mock) = setup(vec![
        (
            401,
            json!({"code":"expired_auth_token","message":"expired"}),
        ),
        (200, reply()),
    ])
    .await;
    client
        .files()
        .update_retention(
            &id(),
            "name",
            None,
            UpdateRetentionOptions::default().with_bypass_governance(BypassGovernance),
        )
        .await
        .unwrap();
    assert_eq!(*mock.auth.lock().unwrap(), 2);
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].1["bypassGovernance"], true);
    assert_eq!(calls[1].1["bypassGovernance"], true);
}
#[tokio::test(start_paused = true)]
async fn bypass_retry_keeps_flag() {
    let (client, mock) = setup(vec![
        (503, json!({"code":"service_unavailable","message":"retry"})),
        (200, reply()),
    ])
    .await;
    client
        .files()
        .update_retention(
            &id(),
            "name",
            None,
            UpdateRetentionOptions::default().with_bypass_governance(BypassGovernance),
        )
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].1, calls[1].1);
    assert_eq!(calls[1].1["bypassGovernance"], true);
}

#[test]
fn governance_audit_contract_is_explicit_and_has_no_logging_dependency() {
    let spec = include_str!("../docs/product-specs/features/lock-bypass-governance/spec.md");
    assert!(spec.contains("The SDK emits no log output"));
    assert!(spec.contains("the application owns audit logging"));
    assert!(!spec.contains("Bypass requests MUST be logged at `debug`"));
    let public_docs = include_str!("../src/files/delete.rs");
    assert!(public_docs.contains("The SDK emits no"));
    assert!(public_docs.contains("applications are responsible for recording bypass requests"));
    let manifest = include_str!("../Cargo.toml");
    let direct_dependencies = manifest
        .split("[dependencies]")
        .nth(1)
        .unwrap()
        .split("[target.")
        .next()
        .unwrap();
    assert!(
        !direct_dependencies
            .lines()
            .any(|line| line.trim_start().starts_with("log =")
                || line.trim_start().starts_with("tracing ="))
    );
}
