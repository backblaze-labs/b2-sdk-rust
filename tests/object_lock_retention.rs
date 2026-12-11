#![cfg(feature = "unstable-data-plane")]
use b2_sdk::files::retention::{FileRetention, FileRetentionState, UpdateRetentionOptions};
use b2_sdk::transport::{BoxFuture, HttpTransport, TransportError};
use b2_sdk::types::FileId;
use b2_sdk::types::RetentionMode;
use b2_sdk::{Client, ClientOptions};
use bytes::Bytes;
use http::{Request, Response};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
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
fn reply(retention: Value) -> Value {
    json!({"fileId":"version-id","fileName":"name","fileRetention":retention})
}
fn setting(mode: RetentionMode, millis: u64) -> FileRetention {
    FileRetention::new(mode, UNIX_EPOCH + Duration::from_millis(millis))
}
#[tokio::test]
async fn update_retention_request_body() {
    let (client, mock) = setup(vec![(
        200,
        reply(json!({"mode":"governance","retainUntilTimestamp":123456})),
    )])
    .await;
    let result = client
        .files()
        .update_retention(
            &id(),
            "name",
            Some(setting(RetentionMode::Governance, 123456)),
            UpdateRetentionOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(result.file_id, id());
    assert_eq!(result.file_name, "name");
    assert_eq!(
        match result.retention {
            FileRetentionState::Set(value) => value.retain_until,
            _ => panic!("expected set"),
        },
        UNIX_EPOCH + Duration::from_millis(123456)
    );
    let calls = mock.calls.lock().unwrap();
    assert!(calls[0].0.ends_with("b2_update_file_retention"));
    assert_eq!(
        calls[0].1,
        json!({"fileId":"version-id","fileName":"name","fileRetention":{"mode":"governance","retainUntilTimestamp":123456},"bypassGovernance":false})
    );
}
#[tokio::test]
async fn clear_retention_body_has_null_mode_and_timestamp() {
    let (client, mock) = setup(vec![(
        200,
        reply(json!({"mode":null,"retainUntilTimestamp":null})),
    )])
    .await;
    assert_eq!(
        client
            .files()
            .update_retention(&id(), "name", None, UpdateRetentionOptions::default())
            .await
            .unwrap()
            .retention,
        FileRetentionState::Unset
    );
    assert_eq!(
        mock.calls.lock().unwrap()[0].1,
        json!({"fileId":"version-id","fileName":"name","fileRetention":{"mode":null,"retainUntilTimestamp":null},"bypassGovernance":false})
    );
}
#[tokio::test]
async fn update_retention_response_envelope_shape() {
    let (client,_)=setup(vec![(200,reply(json!({"isClientAuthorizedToRead":true,"value":{"mode":"compliance","retainUntilTimestamp":456}}))) ]).await;
    let result = client
        .files()
        .update_retention(
            &id(),
            "name",
            Some(setting(RetentionMode::Governance, 123)),
            UpdateRetentionOptions::default(),
        )
        .await
        .unwrap();
    let FileRetentionState::Set(value) = result.retention else {
        panic!("expected set")
    };
    assert_eq!(value.mode, RetentionMode::Compliance);
    assert_eq!(value.retain_until, UNIX_EPOCH + Duration::from_millis(456));
}
#[tokio::test]
async fn unreadable_update_response_is_not_unset() {
    let (client, _) = setup(vec![(
        200,
        reply(json!({"isClientAuthorizedToRead":false,"value":null})),
    )])
    .await;
    let result = client
        .files()
        .update_retention(&id(), "name", None, UpdateRetentionOptions::default())
        .await
        .unwrap();
    assert_eq!(result.retention, FileRetentionState::Unauthorized);
}
#[tokio::test]
async fn unknown_mode_and_pre_epoch_rejected_without_request() {
    let (client, mock) = setup(vec![]).await;
    for value in [
        FileRetention::new(RetentionMode::Unknown("future".into()), UNIX_EPOCH),
        FileRetention::new(
            RetentionMode::Governance,
            UNIX_EPOCH - Duration::from_secs(1),
        ),
    ] {
        let err = client
            .files()
            .update_retention(
                &id(),
                "name",
                Some(value),
                UpdateRetentionOptions::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind(), b2_sdk::ErrorKind::InvalidConfig);
    }
    assert!(mock.calls.lock().unwrap().is_empty());
}
#[tokio::test]
async fn empty_identifiers_rejected_without_request() {
    let (client, mock) = setup(vec![]).await;
    assert_eq!(
        client
            .files()
            .update_retention(&id(), "", None, UpdateRetentionOptions::default())
            .await
            .unwrap_err()
            .kind(),
        b2_sdk::ErrorKind::InvalidConfig
    );
    assert!(FileId::new("").is_err());
    assert!(mock.calls.lock().unwrap().is_empty());
}
#[cfg(unix)]
#[tokio::test]
async fn retention_accepts_the_largest_signed_wire_timestamp() {
    let millis = i64::MAX as u64;
    let (client, _) = setup(vec![(
        200,
        reply(json!({"mode":"governance","retainUntilTimestamp":millis})),
    )])
    .await;
    let result = client
        .files()
        .update_retention(&id(), "name", None, UpdateRetentionOptions::default())
        .await
        .unwrap();
    assert_eq!(
        result.retention,
        FileRetentionState::Set(setting(RetentionMode::Governance, millis))
    );
}

#[test]
fn retention_read_states_preserve_unreadable_unset_and_missing() {
    let mut base: Value =
        serde_json::from_str(include_str!("fixtures/v4/upload_file.json")).unwrap();
    for (wire, expected) in [
        (
            json!({"isClientAuthorizedToRead":false,"value":null}),
            Some(FileRetentionState::Unauthorized),
        ),
        (
            json!({"isClientAuthorizedToRead":true,"value":null}),
            Some(FileRetentionState::Unset),
        ),
        (
            json!({"isClientAuthorizedToRead":true,"value":{"mode":null,"retainUntilTimestamp":null}}),
            Some(FileRetentionState::Unset),
        ),
    ] {
        base["fileRetention"] = wire;
        let info: b2_sdk::files::FileInfo = serde_json::from_value(base.clone()).unwrap();
        assert_eq!(info.retention_state().unwrap(), expected);
        assert_eq!(info.version.retention_state().unwrap(), expected);
    }
    base.as_object_mut().unwrap().remove("fileRetention");
    let info: b2_sdk::files::FileInfo = serde_json::from_value(base).unwrap();
    assert_eq!(info.retention_state().unwrap(), None);
}
#[test]
fn retention_read_set_preserves_unknown_mode() {
    let mut base: Value =
        serde_json::from_str(include_str!("fixtures/v4/upload_file.json")).unwrap();
    base["fileRetention"] = json!({"isClientAuthorizedToRead":true,"value":{"mode":"future","retainUntilTimestamp":123}});
    let version: b2_sdk::types::file::FileVersion = serde_json::from_value(base).unwrap();
    let Some(FileRetentionState::Set(value)) = version.retention_state().unwrap() else {
        panic!("expected set")
    };
    assert_eq!(value.mode, RetentionMode::Unknown("future".into()));
    assert_eq!(value.retain_until, UNIX_EPOCH + Duration::from_millis(123));
}
#[tokio::test(start_paused = true)]
async fn compliance_shortening_error_classified() {
    let (client, mock) = setup(vec![(
        400,
        json!({"code":"bad_request","message":"refused"}),
    )])
    .await;
    let err = client
        .files()
        .update_retention(&id(), "name", None, UpdateRetentionOptions::default())
        .await
        .unwrap_err();
    assert_eq!(
        (err.status(), err.b2_code()),
        (Some(400), Some("bad_request"))
    );
    assert!(!err.is_retryable());
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}
#[tokio::test(start_paused = true)]
async fn update_retention_refreshes_expired_token() {
    let (client, mock) = setup(vec![
        (
            401,
            json!({"code":"expired_auth_token","message":"expired"}),
        ),
        (200, reply(json!({"mode":null,"retainUntilTimestamp":null}))),
    ])
    .await;
    client
        .files()
        .update_retention(&id(), "name", None, UpdateRetentionOptions::default())
        .await
        .unwrap();
    assert_eq!(*mock.auth.lock().unwrap(), 2);
    assert_eq!(mock.calls.lock().unwrap().len(), 2);
}
#[tokio::test]
async fn update_retention_future_is_send() {
    let (client, _) = setup(vec![(
        200,
        reply(json!({"mode":null,"retainUntilTimestamp":null})),
    )])
    .await;
    tokio::spawn(async move {
        client
            .files()
            .update_retention(&id(), "name", None, UpdateRetentionOptions::default())
            .await
            .unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn update_retention_rejects_wrong_identity_and_incomplete_response() {
    for response in [
        json!({"fileId":"other","fileName":"name","fileRetention":null}),
        json!({"fileId":"version-id","fileName":"other","fileRetention":null}),
        json!({"fileId":"version-id","fileName":"name"}),
        reply(json!({"mode":"governance","retainUntilTimestamp":null})),
    ] {
        let (client, mock) = setup(vec![(200, response)]).await;
        let err = client
            .files()
            .update_retention(&id(), "name", None, UpdateRetentionOptions::default())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), b2_sdk::ErrorKind::Serialization);
        assert_eq!(mock.calls.lock().unwrap().len(), 1);
    }
}
#[test]
fn malformed_retention_read_does_not_look_unset() {
    let mut base: Value =
        serde_json::from_str(include_str!("fixtures/v4/upload_file.json")).unwrap();
    base["fileRetention"] = json!({"isClientAuthorizedToRead":true,"value":{"mode":"governance","retainUntilTimestamp":null}});
    let info: b2_sdk::files::FileInfo = serde_json::from_value(base).unwrap();
    assert!(info.retention_state().is_err());
}
#[test]
fn retention_mode_wire_strings_and_unknown_roundtrip() {
    assert_eq!(
        serde_json::to_string(&RetentionMode::Governance).unwrap(),
        "\"governance\""
    );
    assert_eq!(
        serde_json::to_string(&RetentionMode::Compliance).unwrap(),
        "\"compliance\""
    );
    assert_eq!(
        serde_json::from_str::<RetentionMode>("\"future\"").unwrap(),
        RetentionMode::Unknown("future".into())
    );
}

#[tokio::test]
async fn list_versions_retains_read_authorization_state() {
    use futures_util::StreamExt;
    let mut file: Value =
        serde_json::from_str(include_str!("fixtures/v4/upload_file.json")).unwrap();
    file["fileRetention"] = json!({"isClientAuthorizedToRead":false,"value":null});
    let (client, _) = setup(vec![(
        200,
        json!({"files":[file],"nextFileName":null,"nextFileId":null}),
    )])
    .await;
    let bucket = b2_sdk::types::BucketId::new("bucket").unwrap();
    let mut stream = Box::pin(
        client
            .files()
            .list_versions(&bucket, b2_sdk::files::ListOptions::default())
            .unwrap(),
    );
    match stream.next().await.unwrap().unwrap() {
        b2_sdk::files::FileEntry::File(version) => assert_eq!(
            version.retention_state().unwrap(),
            Some(FileRetentionState::Unauthorized)
        ),
        _ => panic!("expected file version"),
    }
}

#[tokio::test(start_paused = true)]
async fn update_retention_retries_transient_server_error() {
    let (client, mock) = setup(vec![
        (500, json!({"code":"server_error","message":"retry"})),
        (200, reply(json!({"mode":null,"retainUntilTimestamp":null}))),
    ])
    .await;
    let result = client
        .files()
        .update_retention(&id(), "name", None, UpdateRetentionOptions::default())
        .await
        .unwrap();
    assert_eq!(result.retention, FileRetentionState::Unset);
    assert_eq!(mock.calls.lock().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn permanent_retention_refusals_preserve_service_codes() {
    for (status, code) in [
        (400, "metadata_exceeded"),
        (403, "access_denied"),
        (405, "method_not_allowed"),
    ] {
        let (client, mock) = setup(vec![(status, json!({"code":code,"message":"refused"}))]).await;
        let err = client
            .files()
            .update_retention(&id(), "name", None, UpdateRetentionOptions::default())
            .await
            .unwrap_err();
        assert_eq!((err.status(), err.b2_code()), (Some(status), Some(code)));
        assert!(!err.is_retryable());
        assert_eq!(mock.calls.lock().unwrap().len(), 1);
    }
}
#[tokio::test]
async fn retention_timestamp_overflow_is_rejected_locally() {
    if let Some(time) = UNIX_EPOCH.checked_add(Duration::from_millis(i64::MAX as u64 + 1)) {
        let (client, mock) = setup(vec![]).await;
        let err = client
            .files()
            .update_retention(
                &id(),
                "name",
                Some(FileRetention::new(RetentionMode::Governance, time)),
                UpdateRetentionOptions::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind(), b2_sdk::ErrorKind::InvalidConfig);
        assert!(mock.calls.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn service_validates_retention_timestamp_range() {
    let docs = include_str!("../src/files/retention.rs");
    assert!(docs.contains("B2 validates the accepted timestamp range"));
    let (client, mock) = setup(vec![(
        400,
        json!({"code":"bad_request","message":"invalid retention"}),
    )])
    .await;
    let far_future = UNIX_EPOCH + Duration::from_secs(4_102_444_800);
    let error = client
        .files()
        .update_retention(
            &id(),
            "name",
            Some(FileRetention::new(RetentionMode::Governance, far_future)),
            UpdateRetentionOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        (error.status(), error.b2_code()),
        (Some(400), Some("bad_request"))
    );
    assert_eq!(
        mock.calls.lock().unwrap()[0].1["fileRetention"]["retainUntilTimestamp"],
        4_102_444_800_000_i64
    );
}

#[tokio::test]
async fn retention_update_rejects_malformed_success_payloads() {
    for (body, diagnostic) in [
        (json!({}), "retention response identity mismatch"),
        (reply(json!("invalid")), "invalid retention value"),
        (
            reply(json!({"retainUntilTimestamp":123})),
            "retention mode missing",
        ),
        (
            reply(json!({"mode":7,"retainUntilTimestamp":123})),
            "invalid retention mode",
        ),
        (
            reply(json!({"mode":"governance","retainUntilTimestamp":9223372036854775808u64})),
            "retention timestamp overflows",
        ),
        (
            reply(json!({"isClientAuthorizedToRead":7})),
            "invalid retention authorization envelope",
        ),
    ] {
        let (client, mock) = setup(vec![(200, body)]).await;
        let error = client
            .files()
            .update_retention(&id(), "name", None, UpdateRetentionOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
        assert!(error.to_string().contains(diagnostic), "{error}");
        assert_eq!(mock.calls.lock().unwrap().len(), 1);
    }
}
