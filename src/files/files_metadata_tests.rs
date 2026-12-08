//! File metadata contracts exercised through the public client and scripted transport.
use crate::transport::{BoxFuture, HttpTransport, TransportError};
use crate::types::FileId;
use crate::{Client, ClientOptions};
use bytes::Bytes;
use http::{Request, Response};
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
struct Mock {
    calls: Mutex<Vec<(String, serde_json::Value)>>,
}
impl HttpTransport for Mock {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let path = request.uri().path().to_owned();
        let body = if path.ends_with("b2_authorize_account") {
            include_str!("../../tests/fixtures/v4/authorize_account_master.json")
        } else {
            assert!(
                !request
                    .headers()
                    .keys()
                    .any(|h| h.as_str().starts_with("x-bz-server-side-encryption"))
            );
            self.calls
                .lock()
                .unwrap()
                .push((path, serde_json::from_slice(request.body()).unwrap()));
            include_str!("../../tests/fixtures/v4/upload_file.json")
        };
        Box::pin(async move { Ok(Response::new(Bytes::copy_from_slice(body.as_bytes()))) })
    }
}

#[tokio::test]
async fn info_by_id_parses_v4_fixture() {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().transport(mock.clone()),
    )
    .await
    .unwrap();
    let id = FileId::new(
        "4_z4a48fe8875c6214145260818_f000000000000000a_d20261101_m000000_c000_v0001000_t0000",
    )
    .unwrap();
    let info = client.files().info_by_id(&id).await.unwrap();
    assert_eq!(info.version.file_id, id);
    assert_eq!(info.version.file_name, "dir/a b.txt");
    assert_eq!(info.version.content_length, 3);
    assert_eq!(info.version.content_type, "text/plain");
    assert_eq!(info.version.upload_timestamp.0, 1761955200000);
    assert_eq!(
        info.version
            .file_info
            .get("src_last_modified_millis")
            .map(String::as_str),
        Some("1761955200000")
    );
    assert_eq!(
        mock.calls.lock().unwrap().as_slice(),
        &[(
            "/b2api/v4/b2_get_file_info".into(),
            serde_json::json!({"fileId":id})
        )]
    );
}

#[tokio::test]
async fn info_by_name_exact_match_and_not_found() {
    use crate::types::BucketId;
    use std::collections::VecDeque;
    #[derive(Debug)]
    struct Pages {
        pages: Mutex<VecDeque<serde_json::Value>>,
        calls: Mutex<Vec<(String, serde_json::Value)>>,
    }
    impl HttpTransport for Pages {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let path = request.uri().path().to_owned();
            assert!(
                !request
                    .headers()
                    .keys()
                    .any(|h| h.as_str().starts_with("x-bz-server-side-encryption"))
            );
            let body = if path.ends_with("b2_authorize_account") {
                include_str!("../../tests/fixtures/v4/authorize_account_master.json").to_owned()
            } else {
                self.calls
                    .lock()
                    .unwrap()
                    .push((path, serde_json::from_slice(request.body()).unwrap()));
                self.pages
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("unexpected request")
                    .to_string()
            };
            Box::pin(async move { Ok(Response::new(Bytes::from(body))) })
        }
    }
    let row: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/v4/upload_file.json")).unwrap();
    let mut collision = row.clone();
    collision["fileName"] = "dir/a b.txt-suffix".into();
    let mut hidden = row.clone();
    hidden["action"] = "hide".into();
    let pages = vec![
        serde_json::json!({"files":[row]}),
        serde_json::json!({"files":[collision]}),
        serde_json::json!({"files":[]}),
        serde_json::json!({"files":[hidden]}),
    ];
    let mock = Arc::new(Pages {
        pages: Mutex::new(pages.into()),
        calls: Mutex::new(vec![]),
    });
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().transport(mock.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("bucket").unwrap();
    let name = "dir/a b.txt";
    let info = client.files().info_by_name(&bucket, name).await.unwrap();
    assert_eq!(info.version.file_name, name);
    for _ in 0..3 {
        assert!(
            client
                .files()
                .info_by_name(&bucket, name)
                .await
                .unwrap_err()
                .is_not_found()
        );
    }
    assert!(
        client
            .files()
            .info_by_name(&bucket, "")
            .await
            .unwrap_err()
            .is_not_found()
    );
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 4);
    assert!(calls.iter().all(|(path, body)| path=="/b2api/v4/b2_list_file_names" && *body==serde_json::json!({"bucketId":"bucket","maxFileCount":1,"startFileName":name,"prefix":name})));
}

#[test]
fn sse_c_key_canary_and_authorization_envelopes() {
    let mut value: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/v4/upload_file.json")).unwrap();
    value["serverSideEncryption"] = serde_json::json!({"mode":"SSE-C","algorithm":"AES256","customerKeyMd5":"md5-value","customerKey":"secret-canary"});
    value["fileRetention"] = serde_json::json!({"isClientAuthorizedToRead":false,"value":null});
    value["legalHold"] = serde_json::json!({"isClientAuthorizedToRead":true,"value":"on"});
    let info: crate::files::FileInfo = serde_json::from_value(value).unwrap();
    let enc = info.server_side_encryption.as_ref().unwrap();
    assert_eq!(
        enc.encryption,
        crate::types::Encryption::SseC(crate::types::EncryptionAlgorithm::Aes256)
    );
    assert!(
        !info
            .file_retention
            .as_ref()
            .unwrap()
            .is_client_authorized_to_read
    );
    assert_eq!(
        info.legal_hold.as_ref().unwrap().value.as_ref().unwrap(),
        "on"
    );
    assert!(!format!("{info:?}").contains("secret-canary"));
    assert!(!format!("{info:?}").contains("md5-value"));
}

#[test]
fn large_file_sha1_distinct_from_content_sha1_and_unknown_state() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/v4/list_file_names.json")).unwrap();
    let mut value = fixture["files"][1].clone();
    value["action"] = "future-action".into();
    let info: crate::files::FileInfo = serde_json::from_value(value).unwrap();
    assert_eq!(info.version.content_sha1, crate::types::ContentSha1::None);
    assert_eq!(
        info.large_file_sha1(),
        Some("a9993e364706816aba3e25717850c26c9cd0d89d")
    );
    assert!(
        matches!(info.version.action,crate::types::FileAction::Unknown(ref name) if name=="future-action")
    );
}

#[test]
fn hide_marker_info_accepts_null_content_sha1() {
    let mut value: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/v4/upload_file.json")).unwrap();
    value["action"] = "hide".into();
    value["contentSha1"] = serde_json::Value::Null;
    value["contentLength"] = 0.into();
    value["contentType"] = "application/x-bz-hide-marker".into();
    let info: crate::files::FileInfo = serde_json::from_value(value).unwrap();
    assert_eq!(info.version.content_sha1, crate::types::ContentSha1::None);
    assert_eq!(info.version.action, crate::types::FileAction::Hide);
}

#[test]
fn uploaded_file_with_null_checksum_is_rejected() {
    let mut value: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/v4/upload_file.json")).unwrap();
    value["contentSha1"] = serde_json::Value::Null;
    assert!(serde_json::from_value::<crate::files::FileInfo>(value).is_err());
}

#[tokio::test]
async fn info_refreshes_once_on_expired_token() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug, Default)]
    struct Refresh {
        auth: AtomicUsize,
        info: AtomicUsize,
    }
    impl HttpTransport for Refresh {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let path = request.uri().path();
            let (status, body) = if path.ends_with("b2_authorize_account") {
                self.auth.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    include_str!("../../tests/fixtures/v4/authorize_account_master.json"),
                )
            } else {
                assert_eq!(path, "/b2api/v4/b2_get_file_info");
                assert!(
                    !request
                        .headers()
                        .keys()
                        .any(|h| h.as_str().starts_with("x-bz-server-side-encryption"))
                );
                if self.info.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        401,
                        r#"{"status":401,"code":"expired_auth_token","message":"expired"}"#,
                    )
                } else {
                    (
                        200,
                        include_str!("../../tests/fixtures/v4/upload_file.json"),
                    )
                }
            };
            Box::pin(async move {
                Ok(Response::builder()
                    .status(status)
                    .body(Bytes::copy_from_slice(body.as_bytes()))
                    .unwrap())
            })
        }
    }
    let mock = Arc::new(Refresh::default());
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().transport(mock.clone()),
    )
    .await
    .unwrap();
    let id = FileId::new("file-id").unwrap();
    assert!(client.files().info_by_id(&id).await.is_ok());
    assert_eq!(mock.auth.load(Ordering::SeqCst), 2);
    assert_eq!(mock.info.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn metadata_futures_are_send() {
    use crate::types::BucketId;
    let mock = Arc::new(Mock::default());
    let client = Client::new("key-id", "secret", ClientOptions::new().transport(mock))
        .await
        .unwrap();
    fn assert_send<T: Send>(_: &T) {}
    let id = FileId::new("id").unwrap();
    let files = client.files();
    let future = files.info_by_id(&id);
    assert_send(&future);
    drop(future);
    let bucket = BucketId::new("bucket").unwrap();
    let future = files.info_by_name(&bucket, "name");
    assert_send(&future);
    drop(future);
    let cloned = client.clone();
    tokio::spawn(async move { cloned.files().info_by_id(&FileId::new("id").unwrap()).await })
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn info_server_error_is_classified_without_customer_key_headers() {
    #[derive(Debug, Default)]
    struct Refusal(Mutex<usize>);
    impl HttpTransport for Refusal {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let path = request.uri().path();
            let (status, body) = if path.ends_with("b2_authorize_account") {
                (
                    200,
                    include_str!("../../tests/fixtures/v4/authorize_account_master.json"),
                )
            } else {
                *self.0.lock().unwrap() += 1;
                assert!(
                    !request
                        .headers()
                        .keys()
                        .any(|h| h.as_str().starts_with("x-bz-server-side-encryption"))
                );
                (
                    403,
                    r#"{"status":403,"code":"access_denied","message":"denied"}"#,
                )
            };
            Box::pin(async move {
                Ok(Response::builder()
                    .status(status)
                    .body(Bytes::copy_from_slice(body.as_bytes()))
                    .unwrap())
            })
        }
    }
    let mock = Arc::new(Refusal::default());
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().transport(mock.clone()),
    )
    .await
    .unwrap();
    let err = client
        .files()
        .info_by_id(&FileId::new("id").unwrap())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), crate::ErrorKind::Api);
    assert_eq!(err.status(), Some(403));
    assert_eq!(err.b2_code(), Some("access_denied"));
    assert_eq!(*mock.0.lock().unwrap(), 1);
}

#[test]
fn malformed_encryption_metadata_error_does_not_echo_customer_key() {
    let mut value: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/v4/upload_file.json")).unwrap();
    value["serverSideEncryption"] = serde_json::json!({"mode":42,"customerKey":"secret-canary"});
    let error = serde_json::from_value::<crate::files::FileInfo>(value).unwrap_err();
    assert!(!format!("{error:?} {error}").contains("secret-canary"));
}

#[tokio::test]
async fn metadata_rejects_malformed_success_and_propagates_api_failure() {
    use crate::types::BucketId;

    #[derive(Debug)]
    struct InvalidInfo;
    impl HttpTransport for InvalidInfo {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let (status, body) = match req.uri().path() {
                "/b2api/v4/b2_authorize_account" => (
                    200,
                    include_str!("../../tests/fixtures/v4/authorize_account_master.json"),
                ),
                "/b2api/v4/b2_get_file_info" => (200, r#"{"fileId":"file-id"}"#),
                "/b2api/v4/b2_list_file_names" => {
                    let params: serde_json::Value = serde_json::from_slice(req.body()).unwrap();
                    if params["startFileName"] == "invalid" {
                        (200, r#"{"files":null}"#)
                    } else {
                        (403, r#"{"code":"access_denied","message":"denied"}"#)
                    }
                }
                path => panic!("unexpected API request: {path}"),
            };
            Box::pin(async move {
                Ok(Response::builder()
                    .status(status)
                    .body(Bytes::from_static(body.as_bytes()))
                    .unwrap())
            })
        }
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().transport(Arc::new(InvalidInfo)),
    )
    .await
    .unwrap();
    let files = client.files();
    let error = files
        .info_by_id(&FileId::new("file-id").unwrap())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::Serialization);
    let bucket = BucketId::new("bucket").unwrap();
    let error = files.info_by_name(&bucket, "invalid").await.unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::Serialization);
    let error = files.info_by_name(&bucket, "denied").await.unwrap_err();
    assert_eq!(
        (error.status(), error.b2_code()),
        (Some(403), Some("access_denied"))
    );
}
