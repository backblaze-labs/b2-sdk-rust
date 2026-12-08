use crate::files::delete::{BypassGovernance, DeleteVersionOptions};
use crate::transport::{BoxFuture, HttpTransport, TransportError};
use crate::types::FileId;
use crate::{Client, ClientOptions};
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
                    concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/tests/fixtures/v4/authorize_account_master.json"
                    )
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
    let client = Client::new("id", "secret", ClientOptions::new().transport(mock.clone()))
        .await
        .unwrap();
    (client, mock)
}
fn id() -> FileId {
    FileId::new("file-id").unwrap()
}
#[tokio::test]
async fn delete_sends_name_and_id() {
    let (client, mock) = setup(vec![(200, json!({"fileName":"name","fileId":"file-id"}))]).await;
    let result = client
        .files()
        .delete_version(&id(), "name", DeleteVersionOptions::default())
        .await
        .unwrap();
    assert_eq!(result.file_id, id());
    assert_eq!(result.file_name, "name");
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].0.ends_with("b2_delete_file_version"));
    assert_eq!(calls[0].1, json!({"fileName":"name","fileId":"file-id"}));
}
#[tokio::test]
async fn bypass_off_by_default_on_when_set() {
    let (client, mock) = setup(vec![
        (200, json!({"fileName":"name","fileId":"file-id"})),
        (200, json!({"fileName":"name","fileId":"file-id"})),
    ])
    .await;
    client
        .files()
        .delete_version(&id(), "name", DeleteVersionOptions::default())
        .await
        .unwrap();
    client
        .files()
        .delete_version(
            &id(),
            "name",
            DeleteVersionOptions::default().with_bypass_governance(BypassGovernance),
        )
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    assert!(calls[0].1.get("bypassGovernance").is_none());
    assert_eq!(calls[1].1["bypassGovernance"], true);
}

#[tokio::test(start_paused = true)]
async fn governance_refusal_classified_not_retried() {
    let (client, mock) = setup(vec![(
        401,
        json!({"status":401,"code":"access_denied","message":"governance retention"}),
    )])
    .await;
    let error = client
        .files()
        .delete_version(&id(), "name", DeleteVersionOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::Api);
    assert_eq!(error.status(), Some(401));
    assert_eq!(error.b2_code(), Some("access_denied"));
    assert!(error.is_lock_refusal());
    assert!(!error.is_retryable());
    assert_eq!(*mock.auth.lock().unwrap(), 1);
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}
#[tokio::test(start_paused = true)]
async fn delete_missing_version_not_found() {
    let (client, mock) = setup(vec![(
        400,
        json!({"status":400,"code":"file_not_present","message":"missing"}),
    )])
    .await;
    let error = client
        .files()
        .delete_version(&id(), "name", DeleteVersionOptions::default())
        .await
        .unwrap_err();
    assert!(error.is_not_found());
    assert_eq!(error.b2_code(), Some("file_not_present"));
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}
#[tokio::test(start_paused = true)]
async fn delete_refreshes_once_on_expired_token() {
    let (client, mock) = setup(vec![
        (
            401,
            json!({"code":"expired_auth_token","message":"expired"}),
        ),
        (200, json!({"fileName":"name","fileId":"file-id"})),
    ])
    .await;
    client
        .files()
        .delete_version(&id(), "name", DeleteVersionOptions::default())
        .await
        .unwrap();
    assert_eq!(*mock.auth.lock().unwrap(), 2);
    assert_eq!(mock.calls.lock().unwrap().len(), 2);
}
#[tokio::test(start_paused = true)]
async fn delete_retry_after_503_then_not_found() {
    let (client, mock) = setup(vec![
        (503, json!({"code":"service_unavailable","message":"retry"})),
        (400, json!({"code":"file_not_present","message":"missing"})),
    ])
    .await;
    let error = client
        .files()
        .delete_version(&id(), "name", DeleteVersionOptions::default())
        .await
        .unwrap_err();
    assert!(error.is_not_found());
    assert_eq!(mock.calls.lock().unwrap().len(), 2);
}
#[tokio::test]
async fn empty_name_or_id_rejected_sends_nothing() {
    let (client, mock) = setup(vec![]).await;
    assert_eq!(
        client
            .files()
            .delete_version(&id(), "", DeleteVersionOptions::default())
            .await
            .unwrap_err()
            .kind(),
        crate::ErrorKind::InvalidConfig
    );
    assert!(matches!(
        FileId::new(""),
        Err(crate::types::CoreError::InvalidConfig(_))
    ));
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn compliance_refusal_with_bypass_surfaced() {
    // Scripted response only: the exact real service code still needs human confirmation (#51).
    let (client, mock) = setup(vec![(
        403,
        json!({"status":403,"code":"access_denied","message":"compliance or legal hold"}),
    )])
    .await;
    let error = client
        .files()
        .delete_version(
            &id(),
            "name",
            DeleteVersionOptions::default().with_bypass_governance(BypassGovernance),
        )
        .await
        .unwrap_err();
    assert_eq!(
        (error.status(), error.b2_code()),
        (Some(403), Some("access_denied"))
    );
    assert!(error.to_string().contains("compliance or legal hold"));
    assert!(!error.is_lock_refusal());
    assert_eq!(*mock.auth.lock().unwrap(), 1);
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1["bypassGovernance"], true);
}
#[tokio::test]
async fn delete_refusal_does_not_classify_unrelated_operations() {
    let (client, _) = setup(vec![(
        401,
        json!({"status":401,"code":"access_denied","message":"unrelated"}),
    )])
    .await;
    let error = client
        .files()
        .hide(&crate::types::BucketId::new("bucket").unwrap(), "name")
        .await
        .unwrap_err();
    assert!(!error.is_lock_refusal());
}
#[tokio::test]
async fn delete_future_is_send() {
    let (client, _) = setup(vec![(200, json!({"fileName":"name","fileId":"file-id"}))]).await;
    tokio::spawn(async move {
        client
            .files()
            .delete_version(&id(), "name", DeleteVersionOptions::default())
            .await
            .unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn delete_rejects_mismatched_response_identity() {
    for response in [
        json!({"fileName":"other","fileId":"file-id"}),
        json!({"fileName":"name","fileId":"other"}),
    ] {
        let (client, mock) = setup(vec![(200, response)]).await;
        let error = client
            .files()
            .delete_version(&id(), "name", DeleteVersionOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Serialization);
        assert_eq!(mock.calls.lock().unwrap().len(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn delete_unknown_outcome_is_not_replayed() {
    for status in [500, 502, 504] {
        let (client, mock) = setup(vec![(
            status,
            json!({"code":"server_error","message":"unknown outcome"}),
        )])
        .await;
        let error = client
            .files()
            .delete_version(&id(), "name", DeleteVersionOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.status(), Some(status));
        assert_eq!(mock.calls.lock().unwrap().len(), 1);
    }
}
#[tokio::test]
async fn unrelated_bad_request_is_not_not_found() {
    let (client, _) = setup(vec![(400, json!({"code":"bad_request","message":"bad"}))]).await;
    assert!(
        !client
            .files()
            .delete_version(&id(), "name", DeleteVersionOptions::default())
            .await
            .unwrap_err()
            .is_not_found()
    );
}
#[tokio::test(start_paused = true)]
async fn bypass_without_capability_surfaces_unauthorized() {
    let (client, mock) = setup(vec![(
        401,
        json!({"code":"unauthorized","message":"missing capability"}),
    )])
    .await;
    let err = client
        .files()
        .delete_version(
            &id(),
            "name",
            DeleteVersionOptions::default().with_bypass_governance(BypassGovernance),
        )
        .await
        .unwrap_err();
    assert_eq!(
        (err.status(), err.b2_code()),
        (Some(401), Some("unauthorized"))
    );
    assert!(!err.is_lock_refusal());
    assert_eq!(*mock.auth.lock().unwrap(), 1);
    assert_eq!(mock.calls.lock().unwrap()[0].1["bypassGovernance"], true);
}

#[tokio::test(start_paused = true)]
async fn bypass_delete_refreshes_expired_token_without_stripping_bypass() {
    let (client, mock) = setup(vec![
        (
            401,
            json!({"code":"expired_auth_token","message":"expired"}),
        ),
        (200, json!({"fileName":"name","fileId":"file-id"})),
    ])
    .await;
    client
        .files()
        .delete_version(
            &id(),
            "name",
            DeleteVersionOptions::default().with_bypass_governance(BypassGovernance),
        )
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].1["bypassGovernance"], true);
    assert_eq!(calls[1].1["bypassGovernance"], true);
    assert_eq!(*mock.auth.lock().unwrap(), 2);
}
