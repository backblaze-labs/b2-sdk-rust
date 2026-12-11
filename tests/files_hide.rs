#![cfg(feature = "unstable-data-plane")]
use b2_sdk::transport::{BoxFuture, HttpTransport, TransportError};
use b2_sdk::types::{BucketId, FileAction};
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
async fn setup(script: Vec<(u16, Value)>) -> (Client, Arc<Mock>, BucketId) {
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
    (client, mock, BucketId::new("bucket").unwrap())
}
#[tokio::test]
async fn hide_sends_expected_body_and_parses_marker() {
    let (client, mock, bucket) = setup(vec![(200,json!({"fileId":"marker-id","fileName":"service-name","action":"hide","uploadTimestamp":123}))]).await;
    let marker = client.files().hide(&bucket, "name").await.unwrap();
    assert_eq!(marker.file_id.as_str(), "marker-id");
    assert_eq!(marker.file_name, "service-name");
    assert_eq!(marker.action, FileAction::Hide);
    assert_eq!(marker.upload_timestamp.0, 123);
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].0.ends_with("b2_hide_file"));
    assert_eq!(calls[0].1, json!({"bucketId":"bucket","fileName":"name"}));
}

#[tokio::test]
async fn malformed_hide_marker_is_a_serialization_error() {
    let (client, mock, bucket) = setup(vec![(
        200,
        json!({"fileId":"marker-id","action":"hide","uploadTimestamp":"yesterday"}),
    )])
    .await;
    let error = client.files().hide(&bucket, "name").await.unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    assert!(error.to_string().contains("parsing hide response"));
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn reveal_stops_after_a_listing_error_or_malformed_page() {
    for (status, page, kind) in [
        (403, json!({"code":"unauthorized"}), b2_sdk::ErrorKind::Api),
        (200, json!({"files":null}), b2_sdk::ErrorKind::Serialization),
    ] {
        let (client, mock, bucket) = setup(vec![(status, page)]).await;
        let error = client.files().reveal(&bucket, "name").await.unwrap_err();
        assert_eq!(error.kind(), kind);
        let calls = mock.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].0.ends_with("b2_list_file_versions"));
    }
}
#[tokio::test]
async fn hide_uses_request_name_when_response_omits_it() {
    let (client, _, bucket) = setup(vec![(
        200,
        json!({"fileId":"marker-id","action":"hide","uploadTimestamp":123}),
    )])
    .await;
    assert_eq!(
        client
            .files()
            .hide(&bucket, "name")
            .await
            .unwrap()
            .file_name,
        "name"
    );
}

use b2_sdk::files::hide::Revealed;
fn marker(name: &str, id: &str) -> Value {
    json!({"fileName":name,"fileId":id,"action":"hide","uploadTimestamp":123})
}
fn page(rows: Vec<Value>) -> Value {
    json!({"files":rows,"nextFileName":null,"nextFileId":null})
}
#[tokio::test]
async fn reveal_deletes_newest_marker_only() {
    let (client, mock, bucket) = setup(vec![
        (200, page(vec![marker("name", "marker-id")])),
        (200, json!({"fileId":"marker-id","fileName":"name"})),
    ])
    .await;
    assert_eq!(
        client.files().reveal(&bucket, "name").await.unwrap(),
        Revealed::Removed
    );
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(calls[0].0.ends_with("b2_list_file_versions"));
    assert_eq!(
        calls[0].1,
        json!({"bucketId":"bucket","prefix":"name","startFileName":"name","maxFileCount":1})
    );
    assert!(calls[1].0.ends_with("b2_delete_file_version"));
    assert_eq!(calls[1].1, json!({"fileName":"name","fileId":"marker-id"}));
    assert!(calls[1].1.get("bypassGovernance").is_none());
}
#[tokio::test]
async fn reveal_noop_when_newest_is_upload() {
    let mut upload: Value =
        serde_json::from_str(include_str!("fixtures/v4/upload_file.json")).unwrap();
    upload["fileName"] = json!("name");
    let (client, mock, bucket) = setup(vec![(200, page(vec![upload]))]).await;
    assert_eq!(
        client.files().reveal(&bucket, "name").await.unwrap(),
        Revealed::NotHidden
    );
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}
#[tokio::test]
async fn reveal_absent_name_not_found() {
    for rows in [vec![], vec![marker("name-other", "wrong-id")]] {
        let (client, mock, bucket) = setup(vec![(200, page(rows))]).await;
        assert!(
            client
                .files()
                .reveal(&bucket, "name")
                .await
                .unwrap_err()
                .is_not_found()
        );
        assert_eq!(mock.calls.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn reveal_tolerates_concurrent_removal_only_for_missing_version() {
    for (status, code, expected_ok) in [
        (400, "file_not_present", true),
        (404, "not_found", true),
        (400, "bad_request", false),
        (403, "access_denied", false),
    ] {
        let (client, mock, bucket) = setup(vec![
            (200, page(vec![marker("name", "marker-id")])),
            (
                status,
                json!({"status":status,"code":code,"message":"service refusal"}),
            ),
        ])
        .await;
        let result = client.files().reveal(&bucket, "name").await;
        if expected_ok {
            assert_eq!(result.unwrap(), Revealed::Removed);
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.status(), Some(status));
            assert_eq!(error.b2_code(), Some(code));
        }
        assert_eq!(mock.calls.lock().unwrap().len(), 2);
    }
}
#[tokio::test]
async fn reveal_removes_one_of_two_markers() {
    let (client, mock, bucket) = setup(vec![
        (200, page(vec![marker("name", "newest")])),
        (200, json!({"fileId":"newest","fileName":"name"})),
        (200, page(vec![marker("name", "older")])),
        (200, json!({"fileId":"older","fileName":"name"})),
    ])
    .await;
    assert_eq!(
        client.files().reveal(&bucket, "name").await.unwrap(),
        Revealed::Removed
    );
    assert_eq!(
        client.files().reveal(&bucket, "name").await.unwrap(),
        Revealed::Removed
    );
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[1].1["fileId"], "newest");
    assert_eq!(calls[3].1["fileId"], "older");
}
#[tokio::test]
async fn hide_missing_name_error_classified() {
    let (client, mock, bucket) = setup(vec![(
        404,
        json!({"status":404,"code":"not_found","message":"missing"}),
    )])
    .await;
    let error = client.files().hide(&bucket, "absent").await.unwrap_err();
    assert!(error.is_not_found());
    assert_eq!(error.b2_code(), Some("not_found"));
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}
#[tokio::test(start_paused = true)]
async fn hide_refreshes_once_on_expired_token() {
    let (client, mock, bucket) = setup(vec![
        (
            401,
            json!({"code":"expired_auth_token","message":"expired"}),
        ),
        (
            200,
            json!({"fileId":"marker-id","action":"hide","uploadTimestamp":123}),
        ),
    ])
    .await;
    client.files().hide(&bucket, "name").await.unwrap();
    assert_eq!(*mock.auth.lock().unwrap(), 2);
    assert_eq!(mock.calls.lock().unwrap().len(), 2);
}
#[tokio::test(start_paused = true)]
async fn reveal_refreshes_once_on_expired_token() {
    for on_list in [true, false] {
        let expired = (
            401,
            json!({"code":"expired_auth_token","message":"expired"}),
        );
        let listing = (200, page(vec![marker("name", "marker-id")]));
        let deleted = (200, json!({"fileId":"marker-id","fileName":"name"}));
        let script = if on_list {
            vec![expired, listing, deleted]
        } else {
            vec![listing, expired, deleted]
        };
        let (client, mock, bucket) = setup(script).await;
        assert_eq!(
            client.files().reveal(&bucket, "name").await.unwrap(),
            Revealed::Removed
        );
        assert_eq!(*mock.auth.lock().unwrap(), 2);
        assert_eq!(mock.calls.lock().unwrap().len(), 3);
    }
}
#[tokio::test]
async fn hide_rejects_non_marker_response() {
    let (client, _, bucket) = setup(vec![(
        200,
        json!({"fileId":"id","action":"upload","uploadTimestamp":123}),
    )])
    .await;
    assert_eq!(
        client
            .files()
            .hide(&bucket, "name")
            .await
            .unwrap_err()
            .kind(),
        b2_sdk::ErrorKind::Serialization
    );
}

#[tokio::test]
async fn reveal_unknown_newest_action_never_deletes() {
    let (client, mock, bucket) = setup(vec![(
        200,
        page(vec![
            json!({"fileName":"name","fileId":"version","action":"future"}),
        ]),
    )])
    .await;
    assert_eq!(
        client
            .files()
            .reveal(&bucket, "name")
            .await
            .unwrap_err()
            .kind(),
        b2_sdk::ErrorKind::Serialization
    );
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}
#[tokio::test]
async fn hide_and_reveal_futures_are_send() {
    let (client, _, bucket) = setup(vec![
        (
            200,
            json!({"fileId":"marker-id","action":"hide","uploadTimestamp":123}),
        ),
        (200, page(vec![])),
    ])
    .await;
    let handle = tokio::spawn(async move {
        client.files().hide(&bucket, "name").await.unwrap();
        assert!(
            client
                .files()
                .reveal(&bucket, "name")
                .await
                .unwrap_err()
                .is_not_found()
        );
    });
    handle.await.unwrap();
}
