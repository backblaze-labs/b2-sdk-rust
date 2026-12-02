#![cfg(feature = "unstable-data-plane")]
//! Offline contracts for server-side file and part copy.
use b2_sdk::files::copy::{CopyMetadata, CopyOptions, CopyPartOptions, CopyRange};
use b2_sdk::transport::{BoxFuture, HttpTransport, TransportError};
use b2_sdk::types::{BucketId, FileId};
use b2_sdk::{Client, ClientOptions, ErrorKind};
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
                    "fixtures/v4/authorize_account_master.json"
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
            include_str!("fixtures/v4/upload_file.json").to_owned()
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
    let client = Client::new("id", "secret", ClientOptions::new().transport(mock.clone()))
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
        Err(b2_sdk::types::CoreError::InvalidConfig(_))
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
            CopyOptions::default().range(range),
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
            CopyOptions::default().metadata(CopyMetadata::Replace {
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
                CopyOptions::default().metadata(metadata)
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
            CopyOptions::default().metadata(metadata),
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
            CopyPartOptions::default().range(CopyRange::new(1, 3).unwrap()),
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
        serde_json::from_str(include_str!("fixtures/v4/upload_file.json")).unwrap();
    value["contentType"] = content_type.into();
    value["fileInfo"] = json!({"keep":"value"});
    if let Some((key, id)) = key_id {
        value["fileInfo"][key] = id.into();
    }
    value.to_string()
}
fn key() -> b2_sdk::encryption::SseCustomerKey {
    b2_sdk::encryption::SseCustomerKey::new([42; 32])
}
#[tokio::test]
async fn copy_rekey_swaps_key_id_case_insensitively() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        200,
        info_response(Some(("Sse_C_Key_Id", "old")), "text/plain"),
    ));
    let options = CopyOptions::default()
        .source_sse(key(), Some("old".into()))
        .destination_sse(
            b2_sdk::encryption::SseCustomerKey::new([43; 32]),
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
    let options = CopyOptions::default().destination_sse(key(), Some("same".into()));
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
    let options = CopyOptions::default().source_sse(key(), Some("old".into()));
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
    let options = CopyOptions::default().destination_sse(key(), Some("new".into()));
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
        .metadata(metadata)
        .destination_sse(key(), Some("new".into()));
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
    let options = CopyOptions::default().source_sse(key(), None);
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
            CopyOptions::default().metadata(metadata),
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
                        "fixtures/v4/authorize_account_master.json"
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
        ClientOptions::new().transport(Arc::new(Leaky)),
    )
    .await
    .unwrap();
    let err = client
        .files()
        .copy(
            &source(),
            &bucket(),
            "new",
            CopyOptions::default().source_sse(key(), None),
        )
        .await
        .unwrap_err();
    let text = format!("{err} {err:?}");
    assert!(!text.contains("KioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKio="));
    assert!(!text.contains("SaaDheEjzuynJH8eW6AEpQ=="));
    assert_eq!(err.b2_code(), None);
    assert_eq!(err.request_id(), None);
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
                        "fixtures/v4/authorize_account_master.json"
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
        ClientOptions::new().transport(Arc::new(LeakyTransport)),
    )
    .await
    .unwrap();
    let err = client
        .files()
        .copy(
            &source(),
            &bucket(),
            "new",
            CopyOptions::default().source_sse(key(), None),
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
                        "fixtures/v4/authorize_account_master.json"
                    ))))
                });
            }
            *self.0.lock().unwrap() += 1;
            Box::pin(async { Err(TransportError::outcome_unknown("response timed out")) })
        }
    }
    let mock = Arc::new(Timeout::default());
    let client = Client::new("id", "secret", ClientOptions::new().transport(mock.clone()))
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
        .metadata(metadata)
        .destination_sse(key(), Some("same".into()));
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
        .metadata(metadata)
        .destination_sse(key(), None);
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
    assert!(b2_sdk::encryption::SseCustomerKey::try_from(&[0u8; 31][..]).is_err());
    assert!(b2_sdk::encryption::SseCustomerKey::try_from(&[0u8; 33][..]).is_err());
    assert!(b2_sdk::encryption::SseCustomerKey::try_from(&[0u8; 32][..]).is_ok());
}
#[tokio::test]
#[ignore = "requires explicit live B2 credentials, existing SSE-C source, and customer keys"]
async fn live_sse_c_rekey_roundtrip() {
    use b2_sdk::files::download::DownloadOptions;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use futures_util::StreamExt;
    let value = |name: &str| std::env::var(name).expect("required live test setting missing");
    let source_key = STANDARD
        .decode(value("B2_COPY_SOURCE_KEY_BASE64"))
        .expect("invalid source key");
    let destination_key = STANDARD
        .decode(value("B2_COPY_DEST_KEY_BASE64"))
        .expect("invalid destination key");
    let source_key = b2_sdk::encryption::SseCustomerKey::try_from(source_key.as_slice())
        .expect("source key must be 32 bytes");
    let destination_key = b2_sdk::encryption::SseCustomerKey::try_from(destination_key.as_slice())
        .expect("destination key must be 32 bytes");
    let expected = STANDARD
        .decode(value("B2_COPY_EXPECTED_CONTENT_BASE64"))
        .expect("invalid expected content");
    let source = FileId::new(value("B2_COPY_SOURCE_FILE_ID")).unwrap();
    let bucket = BucketId::new(value("B2_COPY_DEST_BUCKET_ID")).unwrap();
    let client = Client::new(
        value("B2_APPLICATION_KEY_ID"),
        value("B2_APPLICATION_KEY"),
        ClientOptions::new(),
    )
    .await
    .unwrap();
    let options = CopyOptions::default()
        .source_sse(source_key, None)
        .destination_sse(destination_key.clone(), Some("sdk-live-test".into()));
    let copied = client
        .files()
        .copy(&source, &bucket, "sdk-demo/copy/live-rekey", options)
        .await
        .unwrap();
    let mut reader = client
        .files()
        .download_by_id(
            &copied.file_id,
            DownloadOptions::default().sse_customer_key(destination_key),
        )
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert!(bytes == expected, "copied content mismatch");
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
            CopyOptions::default().destination_sse(key(), Some("new".into())),
        )
        .await
        .unwrap_err();
    assert_eq!(err.status(), Some(403));
    assert!(!format!("{err} {err:?}").contains("KioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKio="));
}

#[test]
fn copy_replace_metadata_is_constructible_from_an_external_crate() {
    let metadata = CopyMetadata::Replace {
        content_type: "text/plain".into(),
        info: BTreeMap::new(),
    };
    assert!(matches!(metadata, CopyMetadata::Replace { .. }));
}

#[cfg(feature = "reqwest-backend")]
#[tokio::test]
async fn reqwest_lost_copy_response_is_not_replayed() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::Duration;
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut auth, _) = listener.accept().unwrap();
        let mut input = [0u8; 8192];
        let _ = auth.read(&mut input).unwrap();
        let mut fixture: Value =
            serde_json::from_slice(include_bytes!("fixtures/v4/authorize_account_master.json"))
                .unwrap();
        fixture["apiInfo"]["storageApi"]["apiUrl"] = format!("http://{address}").into();
        fixture["apiInfo"]["storageApi"]["downloadUrl"] = format!("http://{address}").into();
        let response = fixture.to_string();
        write!(
            auth,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            response.len(),
            response
        )
        .unwrap();
        drop(auth);
        let (mut copy, _) = listener.accept().unwrap();
        let _ = copy.read(&mut input).unwrap();
        drop(copy); // Request reached the server; deliberately lose the response.
        listener.set_nonblocking(true).unwrap();
        let mut extra = 0;
        loop {
            loop {
                match listener.accept() {
                    Ok((socket, _)) => {
                        extra += 1;
                        drop(socket);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(error) => panic!("local listener failed: {error}"),
                }
            }
            if done_rx.try_recv().is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        extra
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .api_base(format!("http://{address}"))
            .danger_accept_any_host(),
    )
    .await
    .unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        client
            .files()
            .copy(&source(), &bucket(), "new", CopyOptions::default()),
    )
    .await;
    done_tx.send(()).unwrap();
    let extra = server.join().unwrap();
    let error = result.expect("copy must terminate").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Timeout);
    assert_eq!(extra, 0, "copy was replayed after its response was lost");
}

#[tokio::test]
async fn copy_key_id_values_are_case_sensitive() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        200,
        info_response(Some(("SSE_C_KEY_ID", "OLD")), "text/plain"),
    ));
    let options = CopyOptions::default().destination_sse(key(), Some("old".into()));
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
    let id = b2_sdk::encryption::KeyId::new("key-label").unwrap();
    let key = key().with_key_id(id).unwrap();
    let options = CopyOptions::default()
        .metadata(CopyMetadata::Replace {
            content_type: "text/plain".into(),
            info: BTreeMap::new(),
        })
        .destination_sse(key, None);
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
    let id = b2_sdk::encryption::KeyId::new("key-label").unwrap();
    let key = key().with_key_id(id).unwrap();
    let error = client
        .files()
        .copy(
            &source(),
            &bucket(),
            "new",
            CopyOptions::default().destination_sse(key, Some("different".into())),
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
                CopyOptions::default().destination_sse(key(), Some(id.into())),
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
            CopyOptions::default().destination_sse_b2(),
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
                .destination_sse_b2()
                .destination_sse(key(), None),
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
                .source_sse(key(), None)
                .destination_sse_b2(),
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
                .source_sse(b2_sdk::encryption::SseCustomerKey::new([7; 32]), None)
                .destination_sse_b2()
                .metadata(CopyMetadata::Replace {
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
