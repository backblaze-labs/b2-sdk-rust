use crate::files::legal_hold::{LegalHold, LegalHoldState};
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
    FileId::new("version-id").unwrap()
}
fn reply(hold: Value) -> Value {
    json!({"fileId":"version-id","fileName":"name","legalHold":hold})
}
#[tokio::test]
async fn update_legal_hold_request_body() {
    let (client, mock) = setup(vec![(200, reply(json!("on")))]).await;
    let result = client
        .files()
        .update_legal_hold(&id(), "name", LegalHold::On)
        .await
        .unwrap();
    assert_eq!(
        (result.file_id, result.file_name, result.legal_hold),
        (id(), "name".to_owned(), LegalHold::On)
    );
    let calls = mock.calls.lock().unwrap();
    assert!(calls[0].0.ends_with("b2_update_file_legal_hold"));
    assert_eq!(
        calls[0].1,
        json!({"fileId":"version-id","fileName":"name","legalHold":"on"})
    );
}
#[tokio::test]
async fn off_sends_no_retention_or_bypass() {
    let (client, mock) = setup(vec![(200, reply(json!("off")))]).await;
    let result = client
        .files()
        .update_legal_hold(&id(), "name", LegalHold::Off)
        .await
        .unwrap();
    assert_eq!(result.legal_hold, LegalHold::Off);
    assert_eq!(
        mock.calls.lock().unwrap()[0].1,
        json!({"fileId":"version-id","fileName":"name","legalHold":"off"})
    );
}
#[tokio::test]
async fn unknown_hold_and_empty_name_rejected() {
    let (client, mock) = setup(vec![]).await;
    for (name, hold) in [
        ("name", LegalHold::Unknown("future".into())),
        ("", LegalHold::On),
    ] {
        let err = client
            .files()
            .update_legal_hold(&id(), name, hold)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::InvalidConfig);
    }
    assert!(FileId::new("").is_err());
    assert!(mock.calls.lock().unwrap().is_empty());
}
#[test]
fn hold_wire_and_unknown_roundtrip() {
    assert_eq!(serde_json::to_string(&LegalHold::On).unwrap(), "\"on\"");
    assert_eq!(serde_json::to_string(&LegalHold::Off).unwrap(), "\"off\"");
    assert_eq!(
        serde_json::from_str::<LegalHold>("\"future\"").unwrap(),
        LegalHold::Unknown("future".into())
    );
}
#[test]
fn hold_read_states_preserve_unreadable_unset_and_missing() {
    let mut base: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/v4/upload_file.json"
    )))
    .unwrap();
    for (wire, expected) in [
        (
            json!({"isClientAuthorizedToRead":false,"value":null}),
            Some(LegalHoldState::Unauthorized),
        ),
        (
            json!({"isClientAuthorizedToRead":true,"value":null}),
            Some(LegalHoldState::Unset),
        ),
        (
            json!({"isClientAuthorizedToRead":true,"value":"on"}),
            Some(LegalHoldState::Known(LegalHold::On)),
        ),
        (
            json!({"isClientAuthorizedToRead":true,"value":"future"}),
            Some(LegalHoldState::Known(LegalHold::Unknown("future".into()))),
        ),
    ] {
        base["legalHold"] = wire;
        let info: crate::files::FileInfo = serde_json::from_value(base.clone()).unwrap();
        assert_eq!(info.legal_hold_state().unwrap(), expected);
        assert_eq!(info.version.legal_hold_state().unwrap(), expected);
    }
    base.as_object_mut().unwrap().remove("legalHold");
    let info: crate::files::FileInfo = serde_json::from_value(base).unwrap();
    assert_eq!(info.legal_hold_state().unwrap(), None);
}
#[tokio::test]
async fn listing_preserves_unreadable_hold() {
    use futures_util::StreamExt;
    let mut file: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/v4/upload_file.json"
    )))
    .unwrap();
    file["legalHold"] = json!({"isClientAuthorizedToRead":false,"value":null});
    let (client, _) = setup(vec![(
        200,
        json!({"files":[file],"nextFileName":null,"nextFileId":null}),
    )])
    .await;
    let bucket = crate::types::BucketId::new("bucket").unwrap();
    let mut stream = Box::pin(
        client
            .files()
            .list_versions(&bucket, crate::files::ListOptions::default())
            .unwrap(),
    );
    match stream.next().await.unwrap().unwrap() {
        crate::files::FileEntry::File(version) => assert_eq!(
            version.legal_hold_state().unwrap(),
            Some(LegalHoldState::Unauthorized)
        ),
        _ => panic!("expected file"),
    }
}
#[tokio::test(start_paused = true)]
async fn hold_refusals_are_classified_and_not_replayed() {
    for (status, code) in [
        (400, "bad_request"),
        (403, "access_denied"),
        (405, "method_not_allowed"),
    ] {
        let (client, mock) = setup(vec![(status, json!({"code":code,"message":"refused"}))]).await;
        let err = client
            .files()
            .update_legal_hold(&id(), "name", LegalHold::On)
            .await
            .unwrap_err();
        assert_eq!((err.status(), err.b2_code()), (Some(status), Some(code)));
        assert!(!err.is_retryable());
        assert_eq!(mock.calls.lock().unwrap().len(), 1);
    }
}
#[tokio::test(start_paused = true)]
async fn hold_refreshes_expired_token() {
    let (client, mock) = setup(vec![
        (
            401,
            json!({"code":"expired_auth_token","message":"expired"}),
        ),
        (200, reply(json!("on"))),
    ])
    .await;
    client
        .files()
        .update_legal_hold(&id(), "name", LegalHold::On)
        .await
        .unwrap();
    assert_eq!(*mock.auth.lock().unwrap(), 2);
    assert_eq!(mock.calls.lock().unwrap().len(), 2);
}
#[tokio::test]
async fn hold_rejects_malformed_or_wrong_identity_response() {
    for response in [
        json!({"fileId":"other","fileName":"name","legalHold":"on"}),
        json!({"fileId":"version-id","fileName":"other","legalHold":"on"}),
        json!({"fileId":"version-id","fileName":"name"}),
        reply(json!({"isClientAuthorizedToRead":"invalid"})),
    ] {
        let (client, _) = setup(vec![(200, response)]).await;
        assert_eq!(
            client
                .files()
                .update_legal_hold(&id(), "name", LegalHold::On)
                .await
                .unwrap_err()
                .kind(),
            crate::ErrorKind::Serialization
        );
    }
}
#[tokio::test]
async fn legal_hold_future_is_send() {
    let (client, _) = setup(vec![(200, reply(json!("on")))]).await;
    tokio::spawn(async move {
        client
            .files()
            .update_legal_hold(&id(), "name", LegalHold::On)
            .await
            .unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn transient_hold_error_retries_same_body() {
    let (client, mock) = setup(vec![
        (500, json!({"code":"server_error","message":"retry"})),
        (200, reply(json!("on"))),
    ])
    .await;
    client
        .files()
        .update_legal_hold(&id(), "name", LegalHold::On)
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].1, calls[1].1);
    assert_eq!(
        calls[1].1,
        json!({"fileId":"version-id","fileName":"name","legalHold":"on"})
    );
}
#[test]
fn malformed_legal_hold_is_not_unset() {
    let mut file: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/v4/upload_file.json"
    )))
    .unwrap();
    file["legalHold"] = json!({"isClientAuthorizedToRead":true,"value":7});
    let info: crate::files::FileInfo = serde_json::from_value(file).unwrap();
    assert!(info.legal_hold_state().is_err());
}

#[tokio::test(start_paused = true)]
async fn hold_rate_limit_retries_same_request() {
    let (client, mock) = setup(vec![
        (429, json!({"code":"too_many_requests","message":"retry"})),
        (200, reply(json!("on"))),
    ])
    .await;
    client
        .files()
        .update_legal_hold(&id(), "name", LegalHold::On)
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].1, calls[1].1);
}
