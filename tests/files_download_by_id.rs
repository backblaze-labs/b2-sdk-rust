#![cfg(feature = "unstable-data-plane")]
//! Exact-version download contracts through the public client.
use b2_sdk::files::download::{DownloadOptions, Verification};
use b2_sdk::transport::{BoxFuture, HttpTransport, ResponseBody, TransportError};
use b2_sdk::types::FileId;
use b2_sdk::{Client, ClientOptions};
use bytes::Bytes;
use futures_util::StreamExt;
use http::{Request, Response};
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
struct Mock {
    requests: Mutex<Vec<(String, String, String)>>,
    headers: Mutex<Vec<http::HeaderMap>>,
    payload: Option<(&'static [u8], &'static str)>,
    file_ids: &'static [&'static str],
}
impl HttpTransport for Mock {
    fn execute(&self, _: Request<Bytes>) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        Box::pin(async {
            Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                "../src/transport/fixtures/authorize_account_master.json"
            ))))
        })
    }
    fn execute_stream(
        &self,
        req: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
        self.headers.lock().unwrap().push(req.headers().clone());
        self.requests.lock().unwrap().push((
            req.uri().path_and_query().unwrap().as_str().to_owned(),
            req.headers()["authorization"].to_str().unwrap().into(),
            req.headers()["accept-encoding"].to_str().unwrap().into(),
        ));
        let (bytes, digest) = self
            .payload
            .unwrap_or((b"abc", "a9993e364706816aba3e25717850c26c9cd0d89d"));
        let stream: ResponseBody =
            Box::pin(futures_util::stream::iter([Ok(Bytes::from_static(bytes))]));
        let mut response = Response::builder()
            .status(200)
            .header("content-length", bytes.len())
            .header("content-type", "text/plain")
            .header("x-bz-content-sha1", digest);
        for &file_id in self.file_ids {
            response = response.header("x-bz-file-id", file_id);
        }
        let response = response.body(stream).unwrap();
        Box::pin(async move { Ok(response) })
    }
}

#[tokio::test]
async fn download_by_id_returns_stream_and_metadata() {
    let mock = Arc::new(Mock {
        file_ids: &["file-canary-sensitive"],
        ..Mock::default()
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let file_id = FileId::new("a b+c/é").unwrap();
    let result = client
        .files()
        .download_by_id(&file_id, DownloadOptions::default())
        .await;
    let Err(error) = result else {
        panic!("download by ID returned a reader for a different file version");
    };
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    assert!(
        error
            .to_string()
            .contains("response file ID does not match")
    );
    assert!(!error.is_retryable());
    assert!(!error.to_string().contains("file-canary-sensitive"));
    assert!(!format!("{error:?}").contains("file-canary-sensitive"));
    assert_eq!(
        mock.requests.lock().unwrap().as_slice(),
        &[(
            "/b2api/v4/b2_download_file_by_id?fileId=a+b%2Bc%2F%C3%A9".into(),
            "4_0000000000000000000000000_00000000_000000_acct_EXAMPLE_TOKEN".into(),
            "identity".into()
        )]
    );
}

#[tokio::test]
async fn download_by_id_rejects_conflicting_response_ids() {
    let mock = Mock {
        file_ids: &["requested-file-id", "file-canary-sensitive"],
        ..Mock::default()
    };
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(mock)),
    )
    .await
    .unwrap();
    let result = client
        .files()
        .download_by_id(
            &FileId::new("requested-file-id").unwrap(),
            DownloadOptions::default(),
        )
        .await;
    let Err(error) = result else {
        panic!("download by ID returned a reader with conflicting response file IDs");
    };
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    assert!(!error.is_retryable());
    assert!(!format!("{error} {error:?}").contains("file-canary-sensitive"));
}

#[tokio::test]
async fn download_by_id_accepts_matching_or_absent_response_id() {
    let file_id = FileId::new("file-canary-sensitive").unwrap();
    for file_ids in [&["file-canary-sensitive"][..], &[]] {
        let mock = Arc::new(Mock {
            file_ids,
            ..Mock::default()
        });
        let client = Client::new("id", "secret", ClientOptions::new().with_transport(mock))
            .await
            .unwrap();
        let mut reader = client
            .files()
            .download_by_id(&file_id, DownloadOptions::default())
            .await
            .unwrap();
        assert_eq!(reader.metadata().content_length, 3);
        assert_eq!(
            reader.metadata().file_id.as_ref().map(FileId::as_str),
            file_ids.first().copied()
        );
        assert!(!format!("{:?}", reader.metadata()).contains("file-canary-sensitive"));
        assert_eq!(
            reader.metadata().content_type.as_deref(),
            Some("text/plain")
        );
        assert_eq!(
            reader.next().await.unwrap().unwrap(),
            Bytes::from_static(b"abc")
        );
        assert!(reader.next().await.is_none());
        assert_eq!(reader.verification(), Verification::Verified);
    }
}

#[test]
fn file_id_constructor_rejects_empty() {
    assert!(matches!(
        FileId::new(""),
        Err(ref error) if error.kind() == b2_sdk::ErrorKind::InvalidConfig
    ));
}

#[tokio::test]
async fn sse_c_headers_sent_on_download() {
    use b2_sdk::encryption::SseCustomerKey;
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let key = SseCustomerKey::try_from(&[0x42u8; 32][..]).unwrap();
    let rendered = format!("{key:?}");
    assert!(!rendered.contains("QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI="));
    assert!(!rendered.contains("8NB6psqPvuXCjIqE3J2m5Q=="));
    let options = DownloadOptions::default().with_sse_customer_key(key);
    let reader = client
        .files()
        .download_by_id(&FileId::new("id").unwrap(), options)
        .await
        .unwrap();
    drop(reader);
    let headers = mock.headers.lock().unwrap();
    let headers = &headers[0];
    assert!(headers["x-bz-server-side-encryption-customer-algorithm"] == "AES256");
    assert!(
        headers["x-bz-server-side-encryption-customer-key"]
            == "QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI="
    );
    assert!(headers["x-bz-server-side-encryption-customer-key-md5"] == "8NB6psqPvuXCjIqE3J2m5Q==");
    assert!(headers["x-bz-server-side-encryption-customer-key"].is_sensitive());
    assert!(headers["x-bz-server-side-encryption-customer-key-md5"].is_sensitive());
}

#[test]
fn sse_c_key_wrong_length_rejected() {
    use b2_sdk::encryption::SseCustomerKey;
    for length in [0, 31, 33] {
        let error = SseCustomerKey::try_from(vec![0x42; length].as_slice()).unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    }
    assert!(SseCustomerKey::try_from(&[0x42u8; 32][..]).is_ok());
}

#[tokio::test(start_paused = true)]
async fn by_id_refreshes_once_on_401() {
    use b2_sdk::encryption::SseCustomerKey;
    #[derive(Debug, Default)]
    struct Interrupted {
        requests: Mutex<Vec<(String, Option<String>, http::HeaderMap)>>,
        authorizations: Mutex<usize>,
    }
    impl HttpTransport for Interrupted {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            *self.authorizations.lock().unwrap() += 1;
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            let mut requests = self.requests.lock().unwrap();
            requests.push((
                req.uri().path_and_query().unwrap().as_str().into(),
                req.headers()
                    .get("range")
                    .map(|v| v.to_str().unwrap().into()),
                req.headers().clone(),
            ));
            let attempt = requests.len();
            let (status, length, range, chunks) = match attempt {
                1 => (
                    401,
                    None,
                    None,
                    vec![Ok(Bytes::from_static(
                        br#"{"status":401,"code":"expired_auth_token","message":"expired"}"#,
                    ))],
                ),
                2 => (
                    200,
                    Some("3"),
                    None,
                    vec![
                        Ok(Bytes::from_static(b"ab")),
                        Err(TransportError::new("dropped")),
                    ],
                ),
                3 => (
                    206,
                    Some("1"),
                    Some("bytes 2-2/3"),
                    vec![Ok(Bytes::from_static(b"c"))],
                ),
                _ => panic!("unexpected request"),
            };
            let mut builder = Response::builder().status(status);
            if let Some(v) = length {
                builder = builder.header("content-length", v).header(
                    "x-bz-content-sha1",
                    "a9993e364706816aba3e25717850c26c9cd0d89d",
                );
            }
            if let Some(v) = range {
                builder = builder.header("content-range", v);
            }
            let body: ResponseBody = Box::pin(futures_util::stream::iter(chunks));
            let response = builder.body(body).unwrap();
            Box::pin(async move { Ok(response) })
        }
    }
    let mock = Arc::new(Interrupted::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let options = DownloadOptions::default().with_sse_customer_key(SseCustomerKey::new([0x42; 32]));
    let mut reader = client
        .files()
        .download_by_id(&FileId::new("pinned id+/é").unwrap(), options)
        .await
        .unwrap();
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"ab")
    );
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"c")
    );
    assert!(reader.next().await.is_none());
    assert_eq!(reader.verification(), Verification::Verified);
    assert_eq!(*mock.authorizations.lock().unwrap(), 2);
    let requests = mock.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        requests
            .iter()
            .all(|r| r.0 == "/b2api/v4/b2_download_file_by_id?fileId=pinned+id%2B%2F%C3%A9")
    );
    assert_eq!(requests[2].1.as_deref(), Some("bytes=2-"));
    for (_, _, headers) in requests.iter() {
        assert!(headers["x-bz-server-side-encryption-customer-key"].is_sensitive());
        assert!(headers["x-bz-server-side-encryption-customer-key-md5"].is_sensitive());
        assert!(headers.contains_key("x-bz-server-side-encryption-customer-algorithm"));
    }
}

#[tokio::test(start_paused = true)]
async fn sse_c_key_canary_not_leaked() {
    use b2_sdk::encryption::SseCustomerKey;
    #[derive(Debug)]
    struct Rejected {
        json: bool,
        canaries: Mutex<Vec<String>>,
        requests: Mutex<usize>,
    }
    impl HttpTransport for Rejected {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            *self.requests.lock().unwrap() += 1;
            let id = "file-canary-sensitive";
            let url = req.uri().to_string();
            let key = req.headers()["x-bz-server-side-encryption-customer-key"]
                .to_str()
                .unwrap()
                .to_owned();
            let digest = req.headers()["x-bz-server-side-encryption-customer-key-md5"]
                .to_str()
                .unwrap()
                .to_owned();
            use base64::{Engine as _, engine::general_purpose::STANDARD};
            let key_bytes = STANDARD.decode(&key).unwrap();
            let digest_bytes = STANDARD.decode(&digest).unwrap();
            let key_hex: String = key_bytes.iter().map(|b| format!("{b:02x}")).collect();
            let digest_hex: String = digest_bytes.iter().map(|b| format!("{b:02X}")).collect();
            let encoded_key = b2_sdk::codec::encode_info(&key);
            let raw_key = String::from_utf8(key_bytes).unwrap();
            *self.canaries.lock().unwrap() = vec![
                id.into(),
                url.clone(),
                key.clone(),
                digest.clone(),
                key_hex.clone(),
                digest_hex.clone(),
                encoded_key.clone(),
                raw_key.clone(),
            ];
            let echoed =
                format!("{id} {url} {key} {digest} {key_hex} {digest_hex} {encoded_key} {raw_key}");
            let body = if self.json {
                serde_json::json!({"status":403,"code":"access_denied","message":echoed})
                    .to_string()
            } else {
                echoed
            };
            let stream: ResponseBody =
                Box::pin(futures_util::stream::iter(vec![Ok(Bytes::from(body))]));
            let response = Response::builder()
                .status(403)
                .header("x-bz-request-id", "request-123")
                .body(stream)
                .unwrap();
            Box::pin(async move { Ok(response) })
        }
    }
    for json in [false, true] {
        let mock = Arc::new(Rejected {
            json,
            canaries: Mutex::new(Vec::new()),
            requests: Mutex::new(0),
        });
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(mock.clone()),
        )
        .await
        .unwrap();
        let options =
            DownloadOptions::default().with_sse_customer_key(SseCustomerKey::new([0x42; 32]));
        let error = match client
            .files()
            .download_by_id(&FileId::new("file-canary-sensitive").unwrap(), options)
            .await
        {
            Err(error) => error,
            Ok(_) => panic!("expected error"),
        };
        assert_eq!(error.kind(), b2_sdk::ErrorKind::Api);
        assert_eq!(error.status(), Some(403));
        assert_eq!(error.request_id(), Some("request-123"));
        if json {
            assert_eq!(error.b2_code(), Some("access_denied"));
        }
        let rendered = format!("{error} {error:?}");
        let client_debug = format!("{client:?}");
        for canary in mock.canaries.lock().unwrap().iter() {
            assert!(!rendered.contains(canary));
            assert!(!client_debug.contains(canary));
        }
        assert!(!error.is_retryable());
        assert_eq!(*mock.requests.lock().unwrap(), 1);
    }
}

#[tokio::test]
async fn sse_c_required_but_missing_errors() {
    #[derive(Debug)]
    struct Rejected;
    impl HttpTransport for Rejected {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            let body: ResponseBody =
                Box::pin(futures_util::stream::iter(vec![Ok(Bytes::from_static(
                    br#"{"status":403,"code":"access_denied","message":"missing key"}"#,
                ))]));
            Box::pin(async move { Ok(Response::builder().status(403).body(body).unwrap()) })
        }
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Rejected)),
    )
    .await
    .unwrap();
    let error = match client
        .files()
        .download_by_id(&FileId::new("id").unwrap(), DownloadOptions::default())
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(
        (error.status(), error.b2_code()),
        (Some(403), Some("access_denied"))
    );
    assert!(
        error
            .to_string()
            .ends_with("(if this version is SSE-C encrypted, supply the key)")
    );
}

#[tokio::test]
async fn encoded_key_fingerprint_is_not_exposed_in_request_id() {
    use b2_sdk::encryption::SseCustomerKey;
    #[derive(Debug)]
    struct Rejected;
    impl HttpTransport for Rejected {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            let value = req.headers()["x-bz-server-side-encryption-customer-key-md5"]
                .to_str()
                .unwrap();
            let request_id = format!("request-{}", b2_sdk::codec::encode_info(value));
            let body: ResponseBody = Box::pin(futures_util::stream::iter(vec![Ok(
                Bytes::from_static(br#"{"status":403,"code":"access_denied","message":"denied"}"#),
            )]));
            Box::pin(async move {
                Ok(Response::builder()
                    .status(403)
                    .header("x-bz-request-id", request_id)
                    .body(body)
                    .unwrap())
            })
        }
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Rejected)),
    )
    .await
    .unwrap();
    let options = DownloadOptions::default().with_sse_customer_key(SseCustomerKey::new([0x42; 32]));
    let error = match client
        .files()
        .download_by_id(&FileId::new("file-canary").unwrap(), options)
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("expected error"),
    };
    assert!(error.request_id().is_none());
}

#[tokio::test]
async fn safe_json_download_error_message_is_preserved() {
    #[derive(Debug)]
    struct Rejected;
    impl HttpTransport for Rejected {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            let body: ResponseBody =
                Box::pin(futures_util::stream::iter(vec![Ok(Bytes::from_static(
                    br#"{"status":403,"code":"access_denied","message":"permission denied"}"#,
                ))]));
            Box::pin(async move { Ok(Response::builder().status(403).body(body).unwrap()) })
        }
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Rejected)),
    )
    .await
    .unwrap();
    let error = match client
        .files()
        .download_by_id(
            &FileId::new("file-canary-sensitive").unwrap(),
            DownloadOptions::default(),
        )
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("expected error"),
    };
    assert!(error.to_string().contains("permission denied"));
}

#[tokio::test]
async fn by_id_shares_range_and_sha1_behavior() {
    use b2_sdk::files::download::InvalidRangeResponse;
    #[derive(Debug)]
    struct Ranged {
        status: u16,
        length: &'static str,
        range: &'static str,
        body: &'static [u8],
        requests: Mutex<Vec<String>>,
    }
    impl HttpTransport for Ranged {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            self.requests
                .lock()
                .unwrap()
                .push(req.headers()["range"].to_str().unwrap().into());
            let stream: ResponseBody = Box::pin(futures_util::stream::iter(vec![Ok(
                Bytes::from_static(self.body),
            )]));
            let response = Response::builder()
                .status(self.status)
                .header("content-length", self.length)
                .header("content-range", self.range)
                .header(
                    "x-bz-content-sha1",
                    "a9993e364706816aba3e25717850c26c9cd0d89d",
                )
                .body(stream)
                .unwrap();
            Box::pin(async move { Ok(response) })
        }
    }
    for (offset, length, range, body, expected_verification) in [
        (0, 3, "bytes 0-2/3", &b"abc"[..], Verification::Verified),
        (1, 2, "bytes 1-2/3", &b"bc"[..], Verification::Unavailable),
    ] {
        let mock = Arc::new(Ranged {
            status: 206,
            length: if offset == 0 { "3" } else { "2" },
            range,
            body,
            requests: Mutex::new(Vec::new()),
        });
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(mock.clone()),
        )
        .await
        .unwrap();
        let mut reader = client
            .files()
            .download_by_id(
                &FileId::new("file-id").unwrap(),
                DownloadOptions::default().with_range(offset, length),
            )
            .await
            .unwrap();
        let mut got = Vec::new();
        while let Some(chunk) = reader.next().await {
            got.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(got, body);
        assert_eq!(reader.verification(), expected_verification);
        assert_eq!(
            mock.requests.lock().unwrap()[0],
            format!("bytes={offset}-{}", offset + length - 1)
        );
    }
    let mock = Arc::new(Ranged {
        status: 206,
        length: "2",
        range: "bytes 0-1/3",
        body: b"ab",
        requests: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let error = match client
        .files()
        .download_by_id(
            &FileId::new("file-id").unwrap(),
            DownloadOptions::default().with_range(1, 2),
        )
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("bad range accepted"),
    };
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert!(
        std::error::Error::source(&error)
            .unwrap()
            .is::<InvalidRangeResponse>()
    );
    assert_eq!(mock.requests.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn by_id_error_redacts_file_id() {
    use b2_sdk::encryption::SseCustomerKey;
    #[derive(Debug, Default)]
    struct Broken(Mutex<usize>);
    impl HttpTransport for Broken {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            *self.0.lock().unwrap() += 1;
            let message = format!(
                "{} {}",
                req.uri(),
                req.headers()["x-bz-server-side-encryption-customer-key"]
                    .to_str()
                    .unwrap()
            );
            Box::pin(async move { Err(TransportError::new(message)) })
        }
    }
    let mock = Arc::new(Broken::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let options = DownloadOptions::default().with_sse_customer_key(SseCustomerKey::new([0x42; 32]));
    let error = match client
        .files()
        .download_by_id(&FileId::new("sensitive-file-id").unwrap(), options)
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Transport);
    assert!(!format!("{error} {error:?}").contains("sensitive-file-id"));
    assert!(!format!("{error} {error:?}").contains("QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI="));
    assert_eq!(*mock.0.lock().unwrap(), 20);
}

#[tokio::test]
async fn sse_c_headers_are_used_for_by_name_downloads() {
    use b2_sdk::encryption::SseCustomerKey;
    use b2_sdk::types::BucketName;
    let mock = Arc::new(Mock {
        file_ids: &["file-canary-sensitive"],
        ..Mock::default()
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let options = DownloadOptions::default().with_sse_customer_key(SseCustomerKey::new([0x42; 32]));
    let reader = client
        .files()
        .download_content(&BucketName::new("bucket").unwrap(), "name", options)
        .await
        .unwrap();
    assert_eq!(
        reader.metadata().file_id.as_ref().map(FileId::as_str),
        Some("file-canary-sensitive")
    );
    drop(reader);
    let calls = mock.requests.lock().unwrap();
    assert_eq!(calls[0].0, "/file/bucket/name");
    let headers = mock.headers.lock().unwrap();
    assert!(headers[0]["x-bz-server-side-encryption-customer-key"].is_sensitive());
    assert!(headers[0]["x-bz-server-side-encryption-customer-key-md5"].is_sensitive());
}

#[tokio::test(start_paused = true)]
async fn by_id_resume_preserves_api_code_and_redacts_echo() {
    use b2_sdk::encryption::SseCustomerKey;
    #[derive(Debug, Default)]
    struct Broken(Mutex<usize>);
    impl HttpTransport for Broken {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            let mut count = self.0.lock().unwrap();
            *count += 1;
            let first = *count == 1;
            let stream: ResponseBody = if first {
                Box::pin(futures_util::stream::iter(vec![
                    Ok(Bytes::from_static(b"ab")),
                    Err(TransportError::new("dropped")),
                ]))
            } else {
                let key = req.headers()["x-bz-server-side-encryption-customer-key"]
                    .to_str()
                    .unwrap();
                let body = serde_json::json!({"status":403,"code":"access_denied","message":format!("{} {key}",req.uri())}).to_string();
                Box::pin(futures_util::stream::iter(vec![Ok(Bytes::from(body))]))
            };
            let response = if first {
                Response::builder()
                    .status(200)
                    .header("content-length", "3")
                    .body(stream)
                    .unwrap()
            } else {
                Response::builder().status(403).body(stream).unwrap()
            };
            Box::pin(async move { Ok(response) })
        }
    }
    let mock = Arc::new(Broken::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let options = DownloadOptions::default().with_sse_customer_key(SseCustomerKey::new([0x42; 32]));
    let mut reader = client
        .files()
        .download_by_id(&FileId::new("sensitive-file-id").unwrap(), options)
        .await
        .unwrap();
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"ab")
    );
    let error = reader.next().await.unwrap().unwrap_err();
    assert_eq!(
        (error.kind(), error.status(), error.b2_code()),
        (b2_sdk::ErrorKind::Api, Some(403), Some("access_denied"))
    );
    assert!(!format!("{error} {error:?}").contains("sensitive-file-id"));
    assert!(!format!("{error} {error:?}").contains("QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI="));
    assert!(reader.next().await.is_none());
    assert_eq!(*mock.0.lock().unwrap(), 2);
}

#[tokio::test]
async fn by_id_404_is_not_found() {
    #[derive(Debug, Default)]
    struct Missing(Mutex<usize>);
    impl HttpTransport for Missing {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            *self.0.lock().unwrap() += 1;
            let body: ResponseBody = Box::pin(futures_util::stream::iter(vec![Ok(
                Bytes::from_static(br#"{"status":404,"code":"not_found","message":"missing"}"#),
            )]));
            Box::pin(async move { Ok(Response::builder().status(404).body(body).unwrap()) })
        }
    }
    let mock = Arc::new(Missing::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let error = match client
        .files()
        .download_by_id(&FileId::new("id").unwrap(), DownloadOptions::default())
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("missing ID returned"),
    };
    assert_eq!(
        (error.status(), error.b2_code()),
        (Some(404), Some("not_found"))
    );
    assert!(error.is_not_found());
    assert_eq!(*mock.0.lock().unwrap(), 1);
}

#[tokio::test]
async fn by_id_zero_length_sends_no_request() {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let mut reader = client
        .files()
        .download_by_id(
            &FileId::new("id").unwrap(),
            DownloadOptions::default().with_range(2, 0),
        )
        .await
        .unwrap();
    assert!(reader.next().await.is_none());
    assert_eq!(reader.verification(), Verification::Unavailable);
    assert!(mock.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn by_id_pinned_across_name_change() {
    use b2_sdk::types::BucketName;
    #[derive(Debug, Default)]
    struct Versions {
        current: Mutex<bool>,
        paths: Mutex<Vec<String>>,
    }
    impl HttpTransport for Versions {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            let path = req.uri().path_and_query().unwrap().as_str().to_owned();
            self.paths.lock().unwrap().push(path.clone());
            let current = *self.current.lock().unwrap();
            let bytes = if path == "/file/bucket/name" && current {
                b"xyz"
            } else {
                b"abc"
            };
            let stream: ResponseBody = Box::pin(futures_util::stream::iter(vec![Ok(
                Bytes::from_static(bytes),
            )]));
            let response = Response::builder()
                .status(200)
                .header("content-length", "3")
                .header(
                    "x-bz-file-id",
                    if path == "/file/bucket/name" && current {
                        "new-id"
                    } else {
                        "old-id"
                    },
                )
                .body(stream)
                .unwrap();
            Box::pin(async move { Ok(response) })
        }
    }
    let mock = Arc::new(Versions::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let id = FileId::new("old-id").unwrap();
    let first: Vec<_> = client
        .files()
        .download_by_id(&id, DownloadOptions::default())
        .await
        .unwrap()
        .collect()
        .await;
    *mock.current.lock().unwrap() = true;
    let visible: Vec<_> = client
        .files()
        .download_content(
            &BucketName::new("bucket").unwrap(),
            "name",
            DownloadOptions::default(),
        )
        .await
        .unwrap()
        .collect()
        .await;
    let second: Vec<_> = client
        .files()
        .download_by_id(&id, DownloadOptions::default())
        .await
        .unwrap()
        .collect()
        .await;
    assert_eq!(first[0].as_ref().unwrap(), &Bytes::from_static(b"abc"));
    assert_eq!(visible[0].as_ref().unwrap(), &Bytes::from_static(b"xyz"));
    assert_eq!(second[0].as_ref().unwrap(), &Bytes::from_static(b"abc"));
    assert_eq!(
        mock.paths.lock().unwrap().as_slice(),
        &[
            "/b2api/v4/b2_download_file_by_id?fileId=old-id",
            "/file/bucket/name",
            "/b2api/v4/b2_download_file_by_id?fileId=old-id"
        ]
    );
}

#[tokio::test]
async fn download_metadata_debug_does_not_echo_customer_key() {
    use b2_sdk::encryption::SseCustomerKey;
    #[derive(Debug)]
    struct Echo;
    impl HttpTransport for Echo {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            let key = req.headers()["x-bz-server-side-encryption-customer-key"].clone();
            let stream: ResponseBody = Box::pin(futures_util::stream::iter(vec![Ok(
                Bytes::from_static(b"abc"),
            )]));
            let response = Response::builder()
                .status(200)
                .header("content-length", "3")
                .header("content-type", key)
                .body(stream)
                .unwrap();
            Box::pin(async move { Ok(response) })
        }
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Echo)),
    )
    .await
    .unwrap();
    let options = DownloadOptions::default().with_sse_customer_key(SseCustomerKey::new([0x42; 32]));
    let reader = client
        .files()
        .download_by_id(&FileId::new("id").unwrap(), options)
        .await
        .unwrap();
    let meta = reader.metadata();
    let content_type = meta.content_type.as_ref().unwrap();
    let debug = format!("{meta:?}");
    assert!(debug.contains("DownloadMetadata") && debug.contains("content_length: 3"));
    assert!(debug.contains("content_type: Some(\"[OMITTED]\")"));
    assert!(!debug.contains(content_type));
}

#[tokio::test(start_paused = true)]
async fn retryable_download_error_remains_redacted_when_exhausted() {
    use b2_sdk::encryption::SseCustomerKey;
    #[derive(Debug, Default)]
    struct Busy(Mutex<usize>);
    impl HttpTransport for Busy {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            *self.0.lock().unwrap() += 1;
            let key = req.headers()["x-bz-server-side-encryption-customer-key"]
                .to_str()
                .unwrap();
            let body = serde_json::json!({"status":503,"code":"service_unavailable","message":format!("{} {key}", req.uri())}).to_string();
            let stream: ResponseBody =
                Box::pin(futures_util::stream::iter(vec![Ok(Bytes::from(body))]));
            Box::pin(async move { Ok(Response::builder().status(503).body(stream).unwrap()) })
        }
    }
    let mock = Arc::new(Busy::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let options = DownloadOptions::default().with_sse_customer_key(SseCustomerKey::new([0x42; 32]));
    let error = match client
        .files()
        .download_by_id(&FileId::new("sensitive-file-id").unwrap(), options)
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(
        (error.status(), error.b2_code()),
        (Some(503), Some("service_unavailable"))
    );
    assert_eq!(*mock.0.lock().unwrap(), 20);
    let rendered = format!("{error} {error:?}");
    assert!(!rendered.contains("sensitive-file-id"));
    assert!(!rendered.contains("QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI="));
}

#[tokio::test]
async fn download_by_id_sends_exact_id() {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let reader = client
        .files()
        .download_by_id(&FileId::new("a b+c/é").unwrap(), DownloadOptions::default())
        .await
        .unwrap();
    drop(reader);
    assert_eq!(
        mock.requests.lock().unwrap()[0].0,
        "/b2api/v4/b2_download_file_by_id?fileId=a+b%2Bc%2F%C3%A9"
    );
}

#[tokio::test(start_paused = true)]
async fn sse_c_wrong_key_403_is_not_retried() {
    use b2_sdk::encryption::SseCustomerKey;
    #[derive(Debug, Default)]
    struct Wrong(Mutex<usize>);
    impl HttpTransport for Wrong {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            *self.0.lock().unwrap() += 1;
            assert!(req.headers()["x-bz-server-side-encryption-customer-key"].is_sensitive());
            let body: ResponseBody =
                Box::pin(futures_util::stream::iter(vec![Ok(Bytes::from_static(
                    br#"{"status":403,"code":"access_denied","message":"wrong key"}"#,
                ))]));
            Box::pin(async move { Ok(Response::builder().status(403).body(body).unwrap()) })
        }
    }
    let mock = Arc::new(Wrong::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let options = DownloadOptions::default().with_sse_customer_key(SseCustomerKey::new([0x42; 32]));
    let error = match client
        .files()
        .download_by_id(&FileId::new("file-id").unwrap(), options)
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("wrong key succeeded"),
    };
    assert_eq!(
        (error.status(), error.b2_code()),
        (Some(403), Some("access_denied"))
    );
    assert!(!error.is_retryable());
    assert!(!error.to_string().contains("supply the key"));
    assert_eq!(*mock.0.lock().unwrap(), 1);
}

#[tokio::test]
async fn invalid_adopted_download_url_does_not_leak_canaries() {
    #[derive(Debug)]
    struct Invalid;
    impl HttpTransport for Invalid {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                let mut response: serde_json::Value = serde_json::from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))
                .unwrap();
                response["apiInfo"]["storageApi"]["downloadUrl"] =
                    "https://bad host.invalid/file-id-canary?secret=token-canary".into();
                Ok(Response::new(Bytes::from(response.to_string())))
            })
        }
    }
    let error = match Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Invalid)),
    )
    .await
    {
        Ok(_) => panic!("invalid download endpoint accepted"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidUrlHost);
    let rendered = format!("{error} {error:?}");
    assert!(!rendered.contains("file-id-canary"));
    assert!(!rendered.contains("token-canary"));
}

#[tokio::test]
async fn missing_sse_key_400_preserves_error_and_hint() {
    #[derive(Debug)]
    struct Rejected400;
    impl HttpTransport for Rejected400 {
        fn execute(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            })
        }
        fn execute_stream(
            &self,
            _: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            let body: ResponseBody =
                Box::pin(futures_util::stream::iter(vec![Ok(Bytes::from_static(
                    br#"{"status":400,"code":"bad_request","message":"missing key"}"#,
                ))]));
            Box::pin(async move { Ok(Response::builder().status(400).body(body).unwrap()) })
        }
    }
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Rejected400)),
    )
    .await
    .unwrap();
    let error = match client
        .files()
        .download_by_id(&FileId::new("id").unwrap(), DownloadOptions::default())
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Api);
    assert_eq!(error.status(), Some(400));
    assert_eq!(error.b2_code(), Some("bad_request"));
    assert!(
        error
            .to_string()
            .ends_with("(if this version is SSE-C encrypted, supply the key)")
    );
}

#[tokio::test]
async fn exact_length_read_withholds_corrupt_final_chunk() {
    use tokio::io::AsyncReadExt;

    let mock = Mock {
        payload: Some((b"axc", "a9993e364706816aba3e25717850c26c9cd0d89d")),
        ..Mock::default()
    };
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(mock)),
    )
    .await
    .unwrap();
    let mut reader = client
        .files()
        .download_by_id(&FileId::new("id").unwrap(), DownloadOptions::default())
        .await
        .unwrap();
    let mut buf = vec![0; reader.metadata().content_length as usize];
    let err = reader
        .read_exact(&mut buf)
        .await
        .expect_err("corrupt exact-length read succeeded");
    assert_eq!(
        err.get_ref()
            .unwrap()
            .downcast_ref::<b2_sdk::Error>()
            .unwrap()
            .kind(),
        b2_sdk::ErrorKind::ChecksumMismatch
    );
    assert_eq!(buf, [0; 3], "corrupt final chunk reached the caller");
    assert_eq!(reader.verification(), Verification::Failed);
    assert!(reader.next().await.is_none());
}

#[tokio::test]
async fn empty_object_checksum_resolves_during_setup() {
    for (digest, valid) in [
        ("a9993e364706816aba3e25717850c26c9cd0d89d", false),
        ("da39a3ee5e6b4b0d3255bfef95601890afd80709", true),
    ] {
        let mock = Mock {
            payload: Some((b"", digest)),
            ..Mock::default()
        };
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(Arc::new(mock)),
        )
        .await
        .unwrap();
        let result = client
            .files()
            .download_by_id(&FileId::new("id").unwrap(), DownloadOptions::default())
            .await;
        if valid {
            let mut reader = result.unwrap();
            assert_eq!(reader.verification(), Verification::Verified);
            assert!(reader.next().await.is_none());
        } else {
            assert_eq!(
                result.err().expect("accepted corrupt empty object").kind(),
                b2_sdk::ErrorKind::ChecksumMismatch
            );
        }
    }
}

#[tokio::test]
async fn by_id_range_table_rejects_bad_replies() {
    use b2_sdk::files::download::InvalidRangeResponse;
    use std::error::Error as _;
    #[derive(Debug)]
    struct Reply {
        status: u16,
        length: Option<&'static str>,
        range: Option<&'static str>,
        calls: Mutex<usize>,
    }
    impl HttpTransport for Reply {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let response = if req.uri().path().ends_with("b2_authorize_account") {
                Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                )))
            } else {
                *self.calls.lock().unwrap() += 1;
                let mut builder = Response::builder().status(self.status);
                if let Some(v) = self.length {
                    builder = builder.header("content-length", v);
                }
                if let Some(v) = self.range {
                    builder = builder.header("content-range", v);
                }
                builder.body(Bytes::from_static(b"abc")).unwrap()
            };
            Box::pin(async move { Ok(response) })
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<b2_sdk::transport::ResponseBody>, TransportError>>
        {
            let future = self.execute(req);
            Box::pin(async move {
                let (parts, body) = future.await?.into_parts();
                let stream: b2_sdk::transport::ResponseBody =
                    Box::pin(futures_util::stream::once(async move { Ok(body) }));
                Ok(Response::from_parts(parts, stream))
            })
        }
    }
    let cases = [
        (2, 3, 200, Some("3"), None),
        (0, 3, 200, Some("4"), None),
        (2, 3, 206, Some("3"), Some("bytes 1-3/5")),
        (2, 3, 206, Some("3"), Some("bytes 2-1/5")),
        (2, 3, 206, Some("3"), Some("bytes 2-1/2")),
        (2, 3, 206, Some("3"), Some("bytes +2-4/5")),
        (2, 3, 206, Some("3"), Some("bytes 2-4/4")),
        (2, 3, 206, Some("3"), Some("bytes 2-4/1")),
        (2, 3, 206, Some("3"), Some("bytes 2-3/5")),
        (2, 3, 206, None, Some("bytes 2-4/5")),
        (2, 3, 206, Some("2"), Some("bytes 2-4/5")),
        (0, 3, 200, None, None),
    ];
    for (offset, length, status, content_length, content_range) in cases {
        let mock = Arc::new(Reply {
            status,
            length: content_length,
            range: content_range,
            calls: Mutex::new(0),
        });
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new().with_transport(mock.clone()),
        )
        .await
        .unwrap();
        let result = client
            .files()
            .download_by_id(
                &FileId::new("audit-id").unwrap(),
                DownloadOptions::default().with_range(offset, length),
            )
            .await;
        let error = match result {
            Ok(_) => panic!("accepted bad reply {status} {content_range:?} {content_length:?}"),
            Err(e) => e,
        };
        assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
        assert_eq!(*mock.calls.lock().unwrap(), 1);
        if content_range == Some("bytes 2-4/1") {
            assert!(error.to_string().contains("invalid Content-Range bounds"));
        }
        assert!(
            error
                .source()
                .unwrap()
                .downcast_ref::<InvalidRangeResponse>()
                .is_some()
        );
    }
}
