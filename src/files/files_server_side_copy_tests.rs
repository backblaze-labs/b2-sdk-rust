//! Offline contracts for server-side file and part copy.
use crate::files::copy::{CopyMetadata, CopyOptions, CopyPartOptions, CopyRange};
use crate::transport::{BoxFuture, HttpTransport, TransportError};
use crate::types::{BucketId, FileId};
use crate::{Client, ClientOptions, ErrorKind};
use bytes::Bytes;
use http::{Request, Response};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
struct Mock {
    calls: Mutex<Vec<(String, Value)>>,
    replies: Mutex<VecDeque<(u16, String)>>,
    auth_count: Mutex<usize>,
}
impl HttpTransport for Mock {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let path = request.uri().path().to_owned();
        if path.ends_with("b2_authorize_account") {
            *self.auth_count.lock().unwrap() += 1;
            return Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../../tests/fixtures/v4/authorize_account_master.json"
                ))))
            });
        }
        let value: Value = serde_json::from_slice(request.body()).unwrap();
        let part = value.get("partNumber").and_then(Value::as_u64).unwrap_or(2);
        self.calls.lock().unwrap().push((path.clone(), value));
        let fallback = if path.ends_with("b2_copy_part") {
            json!({"fileId":"large-id","partNumber":part,"contentLength":3,"contentSha1":"abc"})
                .to_string()
        } else {
            include_str!("../../tests/fixtures/v4/upload_file.json").to_owned()
        };
        let (status, body) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or((200, fallback));
        Box::pin(async move {
            Ok(Response::builder()
                .status(status)
                .body(Bytes::from(body))
                .unwrap())
        })
    }
}
async fn setup() -> (Client, Arc<Mock>) {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    (client, mock)
}
fn source() -> FileId {
    FileId::new("source-id").unwrap()
}
fn bucket() -> BucketId {
    BucketId::new("destination-id").unwrap()
}

#[tokio::test]
async fn copy_always_sends_destination_bucket() {
    let (client, mock) = setup().await;
    client
        .files()
        .copy(&source(), &bucket(), "new-name", CopyOptions::default())
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].0.ends_with("b2_copy_file"));
    assert_eq!(
        calls[0].1,
        json!({"sourceFileId":"source-id","destinationBucketId":"destination-id","fileName":"new-name","metadataDirective":"COPY"})
    );
}
#[tokio::test]
async fn copy_name_validation() {
    let (client, mock) = setup().await;
    for name in [String::new(), "x".repeat(1025), "é".repeat(513)] {
        assert_eq!(
            client
                .files()
                .copy(&source(), &bucket(), &name, CopyOptions::default())
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidConfig
        );
    }
    assert!(matches!(
        BucketId::new(""),
        Err(ref error) if error.kind() == crate::ErrorKind::InvalidConfig
    ));
    assert!(mock.calls.lock().unwrap().is_empty());
    client
        .files()
        .copy(
            &source(),
            &bucket(),
            &"x".repeat(1024),
            CopyOptions::default(),
        )
        .await
        .unwrap();
}
#[tokio::test]
async fn copy_range_inclusive_and_malformed() {
    let (client, mock) = setup().await;
    assert!(CopyRange::new(9, 8).is_err());
    for invalid in [
        "bytes=3-2",
        "3-5",
        "bytes=+3-5",
        "bytes=3-",
        "bytes=-5",
        "bytes=a-b",
        "bytes=1-2-3",
    ] {
        assert!(invalid.parse::<CopyRange>().is_err(), "accepted {invalid}");
    }
    assert!(CopyRange::new(3, 3).is_ok());
    assert!("bytes=3-3".parse::<CopyRange>().is_ok());
    let range = "bytes=3-5".parse::<CopyRange>().unwrap();
    client
        .files()
        .copy(
            &source(),
            &bucket(),
            "new",
            CopyOptions::default().with_range(range),
        )
        .await
        .unwrap();
    assert_eq!(mock.calls.lock().unwrap()[0].1["range"], "bytes=3-5");
}
#[tokio::test]
async fn copy_metadata_directive_copy_vs_replace() {
    let (client, mock) = setup().await;
    let info = BTreeMap::from([("key".to_owned(), "value".to_owned())]);
    client
        .files()
        .copy(
            &source(),
            &bucket(),
            "new",
            CopyOptions::default().with_metadata(CopyMetadata::Replace {
                content_type: "text/plain".into(),
                info,
            }),
        )
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls[0].1["metadataDirective"], "REPLACE");
    assert_eq!(calls[0].1["contentType"], "text/plain");
    assert_eq!(calls[0].1["fileInfo"], json!({"key":"value"}));
}
#[tokio::test]
async fn replace_requires_content_type_and_sends_empty_info() {
    let (client, mock) = setup().await;
    let metadata = CopyMetadata::Replace {
        content_type: String::new(),
        info: BTreeMap::new(),
    };
    assert_eq!(
        client
            .files()
            .copy(
                &source(),
                &bucket(),
                "new",
                CopyOptions::default().with_metadata(metadata)
            )
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidConfig
    );
    assert!(mock.calls.lock().unwrap().is_empty());
    let metadata = CopyMetadata::Replace {
        content_type: "text/plain".into(),
        info: BTreeMap::new(),
    };
    client
        .files()
        .copy(
            &source(),
            &bucket(),
            "new",
            CopyOptions::default().with_metadata(metadata),
        )
        .await
        .unwrap();
    assert_eq!(mock.calls.lock().unwrap()[0].1["fileInfo"], json!({}));
}
#[tokio::test]
async fn copy_part_body_and_number_bounds() {
    let (client, mock) = setup().await;
    let large = FileId::new("large-id").unwrap();
    for part in [0, 10001] {
        assert_eq!(
            client
                .files()
                .copy_part(&source(), &large, part, CopyPartOptions::default())
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidConfig
        );
    }
    assert!(mock.calls.lock().unwrap().is_empty());
    let result = client
        .files()
        .copy_part(
            &source(),
            &large,
            2,
            CopyPartOptions::default().with_range(CopyRange::new(1, 3).unwrap()),
        )
        .await
        .unwrap();
    assert_eq!((result.part_number, result.content_length), (2, 3));
    assert_eq!(result.file_id.as_str(), "large-id");
    assert_eq!(result.content_sha1, "abc");
    assert_eq!(
        mock.calls.lock().unwrap()[0].1,
        json!({"sourceFileId":"source-id","largeFileId":"large-id","partNumber":2,"range":"bytes=1-3"})
    );
    for part in [1, 10_000] {
        let result = client
            .files()
            .copy_part(&source(), &large, part, CopyPartOptions::default())
            .await
            .unwrap();
        assert_eq!(result.part_number, part);
    }
}
#[tokio::test]
async fn copy_part_inconsistent_response_errors() {
    for body in [
        json!({"fileId":"wrong","partNumber":2,"contentLength":3,"contentSha1":"abc"}),
        json!({"fileId":"large-id","partNumber":3,"contentLength":3,"contentSha1":"abc"}),
        json!({"fileId":"large-id","partNumber":2,"contentLength":0,"contentSha1":"abc"}),
        json!({"fileId":"large-id","partNumber":2,"contentLength":5000000001u64,"contentSha1":"abc"}),
        json!({"fileId":"large-id","partNumber":2,"contentLength":3,"contentSha1":""}),
    ] {
        let (client, mock) = setup().await;
        mock.replies
            .lock()
            .unwrap()
            .push_back((200, body.to_string()));
        assert!(
            client
                .files()
                .copy_part(
                    &source(),
                    &FileId::new("large-id").unwrap(),
                    2,
                    CopyPartOptions::default()
                )
                .await
                .is_err()
        );
    }
}

fn info_response(key_id: Option<(&str, &str)>, content_type: &str) -> String {
    let mut value: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/v4/upload_file.json")).unwrap();
    value["contentType"] = content_type.into();
    value["fileInfo"] = json!({"keep":"value"});
    if let Some((key, id)) = key_id {
        value["fileInfo"][key] = id.into();
    }
    value.to_string()
}
fn key() -> crate::encryption::SseCustomerKey {
    crate::encryption::SseCustomerKey::new([42; 32])
}
#[tokio::test]
async fn copy_rekey_swaps_key_id_case_insensitively() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        200,
        info_response(Some(("Sse_C_Key_Id", "old")), "text/plain"),
    ));
    let options = CopyOptions::default()
        .with_source_sse(key(), Some("old".into()))
        .with_destination_sse(
            crate::encryption::SseCustomerKey::new([43; 32]),
            Some("new".into()),
        );
    client
        .files()
        .copy(&source(), &bucket(), "new-name", options)
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    assert!(calls[0].0.ends_with("b2_get_file_info"));
    let body = &calls[1].1;
    assert_eq!(body["metadataDirective"], "REPLACE");
    assert_eq!(
        body["fileInfo"],
        json!({"keep":"value","sse_c_key_id":"new"})
    );
    for (field, expected_key, expected_md5) in [
        (
            "sourceServerSideEncryption",
            "KioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKio=",
            "SaaDheEjzuynJH8eW6AEpQ==",
        ),
        (
            "destinationServerSideEncryption",
            "KysrKysrKysrKysrKysrKysrKysrKysrKysrKysrKys=",
            "/e9H4wcrcTrQCZ/b8TKDqg==",
        ),
    ] {
        assert_eq!(body[field]["mode"], "SSE-C");
        assert_eq!(body[field]["algorithm"], "AES256");
        assert_eq!(body[field]["customerKey"], expected_key);
        assert_eq!(body[field]["customerKeyMd5"], expected_md5);
    }
}
#[tokio::test]
async fn copy_rekey_same_id_keeps_copy() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        200,
        info_response(Some(("SSE_C_KEY_ID", "same")), "text/plain"),
    ));
    let options = CopyOptions::default().with_destination_sse(key(), Some("same".into()));
    client
        .files()
        .copy(&source(), &bucket(), "new", options)
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls[1].1["metadataDirective"], "COPY");
    assert!(calls[1].1.get("fileInfo").is_none());
}
#[tokio::test]
async fn copy_source_only_key_removes_id() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        200,
        info_response(Some(("SSE_C_KEY_ID", "old")), "text/plain"),
    ));
    let options = CopyOptions::default().with_source_sse(key(), Some("old".into()));
    client
        .files()
        .copy(&source(), &bucket(), "new", options)
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls[1].1["metadataDirective"], "REPLACE");
    assert_eq!(calls[1].1["fileInfo"], json!({"keep":"value"}));
}
#[tokio::test]
async fn copy_rekey_empty_source_content_type_errors() {
    let (client, mock) = setup().await;
    mock.replies
        .lock()
        .unwrap()
        .push_back((200, info_response(Some(("sse_c_key_id", "old")), "")));
    let options = CopyOptions::default().with_destination_sse(key(), Some("new".into()));
    let error = client
        .files()
        .copy(&source(), &bucket(), "new", options)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidConfig);
    assert!(
        error
            .to_string()
            .contains("source content type must not be empty")
    );
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}
#[tokio::test]
async fn copy_replace_key_id_conflicts_are_rejected() {
    let (client, mock) = setup().await;
    let metadata = CopyMetadata::Replace {
        content_type: "text/plain".into(),
        info: BTreeMap::from([("SSE_C_KEY_ID".into(), "other".into())]),
    };
    let options = CopyOptions::default()
        .with_metadata(metadata)
        .with_destination_sse(key(), Some("new".into()));
    assert_eq!(
        client
            .files()
            .copy(&source(), &bucket(), "new", options)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidConfig
    );
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn copy_sse_c_canary_not_leaked() {
    let (client, mock) = setup().await;
    let encoded = "KioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKio=";
    let fingerprint = "SaaDheEjzuynJH8eW6AEpQ==";
    mock.replies.lock().unwrap().push_back((
        403,
        json!({"code":"access_denied","message":format!("{encoded} {fingerprint}")}).to_string(),
    ));
    let options = CopyOptions::default().with_source_sse(key(), None);
    assert!(!format!("{options:?}").contains(encoded));
    let err = client
        .files()
        .copy(&source(), &bucket(), "new", options)
        .await
        .unwrap_err();
    assert_eq!(err.status(), Some(403));
    let rendered = format!("{err} {err:?}");
    assert!(!rendered.contains(encoded));
    assert!(!rendered.contains(fingerprint));
}
#[tokio::test]
async fn destination_only_sse_c_key_is_redacted_from_copy_error() {
    let (client, mock) = setup().await;
    let encoded = "KioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKio=";
    mock.replies.lock().unwrap().push_back((
        403,
        json!({"code":"access_denied", "message":encoded}).to_string(),
    ));
    let options = CopyOptions::default()
        .with_metadata(CopyMetadata::Replace {
            content_type: "text/plain".into(),
            info: BTreeMap::new(),
        })
        .with_destination_sse(key(), None);
    assert!(super::copy_has_sse_key(&options));
    let error = client
        .files()
        .copy(&source(), &bucket(), "new", options)
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(403));
    assert!(!format!("{error} {error:?}").contains(encoded));
}

#[tokio::test]
async fn copy_too_large_maps_to_typed_error() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        400,
        json!({"code":"source_too_large","message":"too large"}).to_string(),
    ));
    let err = client
        .files()
        .copy(&source(), &bucket(), "new", CopyOptions::default())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Api);
    assert_eq!(err.b2_code(), Some("source_too_large"));
    assert!(err.to_string().contains("large-compose-mixed"));
    assert!(err.to_string().contains("range"));
}
#[tokio::test]
async fn copy_source_404_not_found() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        404,
        json!({"code":"not_found","message":"missing"}).to_string(),
    ));
    let err = client
        .files()
        .copy(&source(), &bucket(), "new", CopyOptions::default())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Api);
    assert_eq!(err.status(), Some(404));
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}
#[tokio::test]
async fn copy_refreshes_once_on_401() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        401,
        json!({"code":"expired_auth_token","message":"expired"}).to_string(),
    ));
    client
        .files()
        .copy(&source(), &bucket(), "new", CopyOptions::default())
        .await
        .unwrap();
    assert_eq!(*mock.auth_count.lock().unwrap(), 2);
    assert_eq!(mock.calls.lock().unwrap().len(), 2);
}
#[tokio::test(start_paused = true)]
async fn copy_retry_only_retryable() {
    for status in [408, 429, 503] {
        let (client, mock) = setup().await;
        mock.replies.lock().unwrap().push_back((
            status,
            json!({"code":"temporary","message":"busy"}).to_string(),
        ));
        client
            .files()
            .copy(&source(), &bucket(), "new", CopyOptions::default())
            .await
            .unwrap();
        assert_eq!(mock.calls.lock().unwrap().len(), 2, "file status {status}");
    }
    for status in [500, 502, 504] {
        let (client, mock) = setup().await;
        mock.replies.lock().unwrap().push_back((
            status,
            json!({"code":"internal_error","message":"failed"}).to_string(),
        ));
        let err = client
            .files()
            .copy(&source(), &bucket(), "new", CopyOptions::default())
            .await
            .unwrap_err();
        assert_eq!(err.status(), Some(status));
        assert_eq!(mock.calls.lock().unwrap().len(), 1, "file status {status}");
    }
    for status in [408, 429, 500, 502, 503, 504] {
        let (client, mock) = setup().await;
        mock.replies.lock().unwrap().push_back((
            status,
            json!({"code":"temporary","message":"failed"}).to_string(),
        ));
        client
            .files()
            .copy_part(
                &source(),
                &FileId::new("large-id").unwrap(),
                2,
                CopyPartOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(mock.calls.lock().unwrap().len(), 2, "part status {status}");
    }
}

#[tokio::test]
async fn replace_info_oversize_surfaces_server_error() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        400,
        json!({"code":"bad_request","message":"info too large"}).to_string(),
    ));
    let metadata = CopyMetadata::Replace {
        content_type: "text/plain".into(),
        info: BTreeMap::from([("large".into(), "x".repeat(8000))]),
    };
    let err = client
        .files()
        .copy(
            &source(),
            &bucket(),
            "new",
            CopyOptions::default().with_metadata(metadata),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Api);
    assert_eq!(err.status(), Some(400));
    assert_eq!(
        mock.calls.lock().unwrap()[0].1["fileInfo"]["large"]
            .as_str()
            .unwrap()
            .len(),
        8000
    );
}

#[tokio::test]
async fn copy_sse_c_error_code_and_request_id_do_not_leak() {
    #[derive(Debug)]
    struct Leaky;
    impl HttpTransport for Leaky {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            if request.uri().path().ends_with("b2_authorize_account") {
                return Box::pin(async {
                    Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                        "../../tests/fixtures/v4/authorize_account_master.json"
                    ))))
                });
            }
            let body =
                json!({"code":"KioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKio=", "message":"denied"})
                    .to_string();
            Box::pin(async move {
                Ok(Response::builder()
                    .status(403)
                    .header("x-bz-request-id", "SaaDheEjzuynJH8eW6AEpQ==")
                    .body(Bytes::from(body))
                    .unwrap())
            })
        }
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Leaky)),
    )
    .await
    .unwrap();
    for options in [
        CopyOptions::default().with_source_sse(key(), None),
        CopyOptions::default().with_destination_sse(key(), None),
    ] {
        let err = client
            .files()
            .copy(&source(), &bucket(), "new", options)
            .await
            .unwrap_err();
        let text = format!("{err} {err:?}");
        assert!(text.contains("B2 returned HTTP 403"), "{text}");
        assert!(!text.contains("denied"), "{text}");
        assert!(!text.contains("KioqKioqKioqKioqKioqKioqKioqKioqKioqKio="));
        assert!(!text.contains("SaaDheEjzuynJH8eW6AEpQ=="));
        assert_eq!(err.b2_code(), None);
        assert_eq!(err.request_id(), None);
    }
}
#[tokio::test(start_paused = true)]
async fn copy_sse_c_transport_error_source_does_not_leak() {
    #[derive(Debug)]
    struct LeakyTransport;
    impl HttpTransport for LeakyTransport {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            if request.uri().path().ends_with("b2_authorize_account") {
                return Box::pin(async {
                    Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                        "../../tests/fixtures/v4/authorize_account_master.json"
                    ))))
                });
            }
            Box::pin(async {
                Err(TransportError::new(
                    "failed KioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKio=",
                ))
            })
        }
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(LeakyTransport)),
    )
    .await
    .unwrap();
    let err = client
        .files()
        .copy(
            &source(),
            &bucket(),
            "new",
            CopyOptions::default().with_source_sse(key(), None),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Transport);
    let rendered = format!(
        "{err} {err:?} {}",
        std::error::Error::source(&err).map_or_else(String::new, ToString::to_string)
    );
    assert!(!rendered.contains("KioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKio="));
}

#[tokio::test(start_paused = true)]
async fn copy_does_not_retry_unknown_outcome_transport_failure() {
    #[derive(Debug, Default)]
    struct Timeout(Mutex<usize>);
    impl HttpTransport for Timeout {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            if request.uri().path().ends_with("b2_authorize_account") {
                return Box::pin(async {
                    Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                        "../../tests/fixtures/v4/authorize_account_master.json"
                    ))))
                });
            }
            *self.0.lock().unwrap() += 1;
            Box::pin(async { Err(TransportError::outcome_unknown("response timed out")) })
        }
    }
    let mock = Arc::new(Timeout::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let err = client
        .files()
        .copy(&source(), &bucket(), "new", CopyOptions::default())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Timeout);
    assert_eq!(*mock.0.lock().unwrap(), 1);
}

#[tokio::test]
async fn copy_replace_sets_matching_key_id_and_rejects_unconfigured_id() {
    let (client, mock) = setup().await;
    let info = BTreeMap::from([
        ("SSE_C_KEY_ID".to_owned(), "same".to_owned()),
        ("keep".to_owned(), "value".to_owned()),
    ]);
    let metadata = CopyMetadata::Replace {
        content_type: "text/plain".into(),
        info,
    };
    let options = CopyOptions::default()
        .with_metadata(metadata)
        .with_destination_sse(key(), Some("same".into()));
    client
        .files()
        .copy(&source(), &bucket(), "new", options)
        .await
        .unwrap();
    assert_eq!(
        mock.calls.lock().unwrap()[0].1["fileInfo"],
        json!({"sse_c_key_id":"same", "keep":"value"})
    );
    let info = BTreeMap::from([("SSE_C_KEY_ID".to_owned(), "old".to_owned())]);
    let metadata = CopyMetadata::Replace {
        content_type: "text/plain".into(),
        info,
    };
    let options = CopyOptions::default()
        .with_metadata(metadata)
        .with_destination_sse(key(), None);
    let error = client
        .files()
        .copy(&source(), &bucket(), "new", options)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidConfig);
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}
#[tokio::test]
async fn copy_sse_c_wrong_key_length() {
    assert!(crate::encryption::SseCustomerKey::try_from(&[0u8; 31][..]).is_err());
    assert!(crate::encryption::SseCustomerKey::try_from(&[0u8; 33][..]).is_err());
    assert!(crate::encryption::SseCustomerKey::try_from(&[0u8; 32][..]).is_ok());
}
#[tokio::test]
async fn copy_rekey_info_lookup_error_does_not_leak_key() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        403,
        json!({"code":"access_denied", "message":"KioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKio="})
            .to_string(),
    ));
    let err = client
        .files()
        .copy(
            &source(),
            &bucket(),
            "new",
            CopyOptions::default().with_destination_sse(key(), Some("new".into())),
        )
        .await
        .unwrap_err();
    assert_eq!(err.status(), Some(403));
    assert!(!format!("{err} {err:?}").contains("KioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKio="));
}

#[tokio::test]
async fn copy_key_id_values_are_case_sensitive() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        200,
        info_response(Some(("SSE_C_KEY_ID", "OLD")), "text/plain"),
    ));
    let options = CopyOptions::default().with_destination_sse(key(), Some("old".into()));
    client
        .files()
        .copy(&source(), &bucket(), "new", options)
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls[1].1["metadataDirective"], "REPLACE");
    assert_eq!(calls[1].1["fileInfo"]["sse_c_key_id"], "old");
}

#[tokio::test]
async fn copy_part_accepts_inclusive_length_boundaries() {
    let (client, mock) = setup().await;
    let large = FileId::new("large-id").unwrap();
    for length in [1u64, 5_000_000_000] {
        mock.replies.lock().unwrap().push_back((
            200,
            json!({"fileId":"large-id","partNumber":2,"contentLength":length,"contentSha1":"abc"})
                .to_string(),
        ));
        let response = client
            .files()
            .copy_part(&source(), &large, 2, CopyPartOptions::default())
            .await
            .unwrap();
        assert_eq!(response.content_length, length);
    }
}

#[tokio::test]
async fn copy_uses_id_from_customer_key() {
    let (client, mock) = setup().await;
    let id = crate::encryption::KeyId::new("key-label").unwrap();
    let key = key().with_key_id(id).unwrap();
    let options = CopyOptions::default()
        .with_metadata(CopyMetadata::Replace {
            content_type: "text/plain".into(),
            info: BTreeMap::new(),
        })
        .with_destination_sse(key, None);
    client
        .files()
        .copy(&source(), &bucket(), "new", options)
        .await
        .unwrap();
    assert_eq!(
        mock.calls.lock().unwrap()[0].1["fileInfo"]["sse_c_key_id"],
        "key-label"
    );
}
#[tokio::test]
async fn copy_rejects_conflicting_key_ids_before_request() {
    let (client, mock) = setup().await;
    let id = crate::encryption::KeyId::new("key-label").unwrap();
    let key = key().with_key_id(id).unwrap();
    let error = client
        .files()
        .copy(
            &source(),
            &bucket(),
            "new",
            CopyOptions::default().with_destination_sse(key, Some("different".into())),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidConfig);
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn copy_rejects_invalid_legacy_key_ids_before_request() {
    let (client, mock) = setup().await;
    for id in [
        "",
        "bad\nlabel",
        "KioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKio=",
    ] {
        let error = client
            .files()
            .copy(
                &source(),
                &bucket(),
                "new",
                CopyOptions::default().with_destination_sse(key(), Some(id.into())),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
    }
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn copy_body_has_destination_sse_b2() {
    let (client, mock) = setup().await;
    client
        .files()
        .copy(
            &source(),
            &bucket(),
            "new",
            CopyOptions::default().with_destination_sse_b2(),
        )
        .await
        .unwrap();
    assert_eq!(
        mock.calls.lock().unwrap()[0].1["destinationServerSideEncryption"],
        json!({"mode":"SSE-B2","algorithm":"AES256"})
    );
}
#[tokio::test]
async fn copy_rejects_conflicting_destination_encryption() {
    let (client, mock) = setup().await;
    let error = client
        .files()
        .copy(
            &source(),
            &bucket(),
            "new",
            CopyOptions::default()
                .with_destination_sse_b2()
                .with_destination_sse(key(), None),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidConfig);
    assert!(mock.calls.lock().unwrap().is_empty());
}
#[tokio::test]
async fn copy_allows_sse_c_source_and_sse_b2_destination() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        200,
        info_response(Some(("sse_c_key_id", "old")), "text/plain"),
    ));
    client
        .files()
        .copy(
            &source(),
            &bucket(),
            "new",
            CopyOptions::default()
                .with_source_sse(key(), None)
                .with_destination_sse_b2(),
        )
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls[1].1["sourceServerSideEncryption"]["mode"], "SSE-C");
    assert_eq!(calls[1].1["fileInfo"], json!({"keep":"value"}));
    assert_eq!(
        calls[1].1["destinationServerSideEncryption"],
        json!({"mode":"SSE-B2","algorithm":"AES256"})
    );
}

#[tokio::test]
async fn sse_b2_copy_preserves_explicit_replacement_key_id_metadata() {
    let (client, mock) = setup().await;
    let mut info = BTreeMap::new();
    info.insert("sse_c_key_id".into(), "business-label".into());
    client
        .files()
        .copy(
            &source(),
            &bucket(),
            "new",
            CopyOptions::default()
                .with_source_sse(crate::encryption::SseCustomerKey::new([7; 32]), None)
                .with_destination_sse_b2()
                .with_metadata(CopyMetadata::Replace {
                    content_type: "text/plain".into(),
                    info,
                }),
        )
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1["fileInfo"]["sse_c_key_id"], "business-label");
}

#[tokio::test]
async fn plaintext_copy_rejects_replacement_metadata_with_a_source_key_id() {
    let (client, mock) = setup().await;
    let error = client
        .files()
        .copy(
            &source(),
            &bucket(),
            "plaintext",
            CopyOptions::default()
                .with_source_sse(key(), Some("source-label".into()))
                .with_metadata(CopyMetadata::Replace {
                    content_type: "text/plain".into(),
                    info: BTreeMap::from([("sse_c_key_id".into(), "source-label".into())]),
                }),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidConfig);
    assert!(
        error
            .to_string()
            .contains("must match the destination key ID")
    );
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[test]
fn copy_range_rejects_either_bound_above_the_unsigned_wire_limit() {
    for wire in [
        "bytes=18446744073709551616-18446744073709551616",
        "bytes=0-18446744073709551616",
    ] {
        let error = wire.parse::<CopyRange>().unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
        assert!(error.to_string().contains("invalid copy range"));
    }
}

#[tokio::test]
async fn copy_returns_provider_failures_and_rejects_malformed_successes() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().extend([
        (200, r#"{"fileId":"missing-fields"}"#.into()),
        (403, r#"{"code":"access_denied","message":"denied"}"#.into()),
        (200, r#"{"fileId":"missing-fields"}"#.into()),
    ]);
    let error = client
        .files()
        .copy(&source(), &bucket(), "copy", CopyOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::Serialization);
    let target = FileId::new("unfinished-id").unwrap();
    let error = client
        .files()
        .copy_part(&source(), &target, 1, CopyPartOptions::default())
        .await
        .unwrap_err();
    assert_eq!(
        (error.status(), error.b2_code()),
        (Some(403), Some("access_denied"))
    );
    let error = client
        .files()
        .copy_part(&source(), &target, 1, CopyPartOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::Serialization);
}

#[tokio::test]
async fn copy_part_sends_both_customer_keys() {
    let (client, mock) = setup().await;
    let options = CopyPartOptions::default()
        .with_source_sse(crate::encryption::SseCustomerKey::new([42; 32]))
        .with_destination_sse(crate::encryption::SseCustomerKey::new([43; 32]));
    client
        .files()
        .copy_part(&source(), &FileId::new("large-id").unwrap(), 2, options)
        .await
        .unwrap();
    let calls = mock.calls.lock().unwrap();
    let body = &calls[0].1;
    for (field, key, digest) in [
        (
            "sourceServerSideEncryption",
            "KioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKio=",
            "SaaDheEjzuynJH8eW6AEpQ==",
        ),
        (
            "destinationServerSideEncryption",
            "KysrKysrKysrKysrKysrKysrKysrKysrKysrKysrKys=",
            "/e9H4wcrcTrQCZ/b8TKDqg==",
        ),
    ] {
        assert_eq!(
            body[field],
            json!({"mode":"SSE-C", "algorithm":"AES256", "customerKey": key, "customerKeyMd5": digest})
        );
    }
}

#[tokio::test]
async fn copy_part_redacts_echoed_customer_keys_on_failure() {
    let (client, mock) = setup().await;
    let source_key = crate::encryption::SseCustomerKey::new([42; 32]);
    let destination_key = crate::encryption::SseCustomerKey::new([43; 32]);
    let source_headers = source_key.headers().unwrap();
    let destination_headers = destination_key.headers().unwrap();
    let secrets = [source_headers, destination_headers]
        .into_iter()
        .flat_map(|headers| {
            [
                "x-bz-server-side-encryption-customer-key",
                "x-bz-server-side-encryption-customer-key-md5",
            ]
            .map(|name| headers.get(name).unwrap().to_str().unwrap().to_owned())
        })
        .collect::<Vec<_>>();
    let message = secrets.join(" ");
    mock.replies.lock().unwrap().push_back((
        403,
        json!({"status":403,"code":"access_denied","message":message}).to_string(),
    ));
    let error = client
        .files()
        .copy_part(
            &source(),
            &FileId::new("large-id").unwrap(),
            1,
            CopyPartOptions::default()
                .with_source_sse(source_key)
                .with_destination_sse(destination_key),
        )
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(403));
    assert_eq!(error.message(), "B2 returned HTTP 403");
    let diagnostic = format!("{error} {error:?}");
    for secret in secrets {
        assert!(!diagnostic.contains(&secret));
    }
}
