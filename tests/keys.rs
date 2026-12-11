#![cfg(feature = "unstable-data-plane")]
//! Key creation contract, driven through the public client and a scripted transport.
use b2_sdk::Client;
use b2_sdk::client::ClientOptions;
use b2_sdk::keys::CreateKeyOptions;
use b2_sdk::transport::{BoxFuture, HttpTransport, TransportError};
use b2_sdk::types::{ApplicationKeyId, Capability};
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
            include_str!("../src/transport/fixtures/authorize_account_master.json")
        } else {
            self.calls
                .lock()
                .unwrap()
                .push((path, serde_json::from_slice(request.body()).unwrap()));
            r#"{"accountId":"0123456789ab","applicationKeyId":"key-id","applicationKey":"secret-canary","keyName":"robot","capabilities":["readFiles"],"expirationTimestamp":null,"bucketId":null,"namePrefix":null}"#
        };
        let response = Response::new(Bytes::copy_from_slice(body.as_bytes()));
        Box::pin(async move { Ok(response) })
    }
}

#[tokio::test]
async fn create_sends_expected_body() {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let options = CreateKeyOptions::builder(vec![Capability::ReadFiles])
        .build()
        .unwrap();
    let created = client.keys().create("robot", options).await.unwrap();
    assert_eq!(created.key.application_key_id.as_str(), "key-id");
    assert_eq!(created.application_key.expose(), "secret-canary");
    assert!(!format!("{created:?}").contains("secret-canary"));
    assert_eq!(created.to_string(), "CreatedKey(key-id, [REDACTED])");
    assert_eq!(
        mock.calls.lock().unwrap().as_slice(),
        &[(
            "/b2api/v3/b2_create_key".into(),
            serde_json::json!({"accountId":"0123456789ab","keyName":"robot","capabilities":["readFiles"]})
        )]
    );
}

#[tokio::test]
async fn lifetime_valid_bounds_and_invalid_options_send_nothing() {
    use std::time::Duration;
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    for (duration, expected) in [
        (Duration::ZERO, None),
        (Duration::from_secs(1), Some(1)),
        (Duration::from_millis(1900), Some(1)),
        (Duration::from_secs(999 * 86400), Some(999 * 86400)),
        (
            Duration::from_nanos(86_400_000_000_000_000 - 1),
            Some(86_399_999),
        ),
    ] {
        let options = CreateKeyOptions::builder(vec![Capability::ReadFiles])
            .with_lifetime(duration)
            .build()
            .unwrap();
        client.keys().create("robot", options).await.unwrap();
        let calls = mock.calls.lock().unwrap();
        let value = calls
            .last()
            .unwrap()
            .1
            .get("validDurationInSeconds")
            .and_then(serde_json::Value::as_u64);
        assert_eq!(value, expected, "duration {duration:?}");
    }
    let count = mock.calls.lock().unwrap().len();
    for duration in [
        Duration::from_millis(500),
        Duration::from_secs(86_400_000),
        Duration::MAX,
    ] {
        let error = CreateKeyOptions::builder(vec![])
            .with_lifetime(duration)
            .build()
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    }
    let error = CreateKeyOptions::builder(vec![])
        .with_name_prefix("x/")
        .build()
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert_eq!(mock.calls.lock().unwrap().len(), count);
}

#[tokio::test]
async fn list_follows_cursor_until_null_and_yields_last_batch() {
    use futures_util::StreamExt;
    use std::collections::VecDeque;
    #[derive(Debug)]
    struct Pages {
        responses: Mutex<VecDeque<&'static str>>,
        requests: Mutex<Vec<serde_json::Value>>,
    }
    impl HttpTransport for Pages {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let response = if request.uri().path().ends_with("b2_authorize_account") {
                include_str!("../src/transport/fixtures/authorize_account_master.json")
            } else {
                self.requests
                    .lock()
                    .unwrap()
                    .push(serde_json::from_slice(request.body()).unwrap());
                self.responses.lock().unwrap().pop_front().unwrap()
            };
            Box::pin(async move { Ok(Response::new(Bytes::copy_from_slice(response.as_bytes()))) })
        }
    }
    let page1 = r#"{"keys":[{"applicationKeyId":"k1","keyName":"one","capabilities":[]}],"nextApplicationKeyId":"cursor-1"}"#;
    let page2 = r#"{"keys":[],"nextApplicationKeyId":"cursor-2"}"#;
    let page3 = r#"{"keys":[{"applicationKeyId":"k3","keyName":"three","capabilities":[]}],"nextApplicationKeyId":null}"#;
    let mock = Arc::new(Pages {
        responses: Mutex::new(VecDeque::from([page1, page2, page3])),
        requests: Mutex::new(vec![]),
    });
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let stream = client.keys().list(Some(2)).unwrap();
    assert!(mock.requests.lock().unwrap().is_empty(), "listing is lazy");
    let collected: Vec<_> = stream.collect().await;
    let names: Vec<_> = collected
        .into_iter()
        .map(|item| item.unwrap().key_name)
        .collect();
    assert_eq!(names, ["one", "three"]);
    let requests = mock.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0]["accountId"], "0123456789ab");
    assert_eq!(requests[0]["maxKeyCount"], 2);
    assert_eq!(requests[1]["startApplicationKeyId"], "cursor-1");
    assert_eq!(requests[2]["startApplicationKeyId"], "cursor-2");
}

#[tokio::test]
async fn repeated_key_cursor_errors_for_nonempty_and_empty_pages() {
    use futures_util::StreamExt;
    use std::collections::VecDeque;

    #[derive(Debug)]
    struct Pages {
        responses: Mutex<VecDeque<&'static str>>,
        requests: Mutex<Vec<serde_json::Value>>,
    }
    impl HttpTransport for Pages {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let response = if request.uri().path().ends_with("b2_authorize_account") {
                include_str!("../src/transport/fixtures/authorize_account_master.json")
            } else {
                let mut requests = self.requests.lock().unwrap();
                requests.push(serde_json::from_slice(request.body()).unwrap());
                assert!(requests.len() <= 2, "listing made an unbounded request");
                self.responses.lock().unwrap().pop_front().unwrap()
            };
            Box::pin(async move { Ok(Response::new(Bytes::copy_from_slice(response.as_bytes()))) })
        }
    }

    let first = r#"{"keys":[{"applicationKeyId":"k1","keyName":"one","capabilities":[]}],"nextApplicationKeyId":"same"}"#;
    for repeated in [
        r#"{"keys":[{"applicationKeyId":"k2","keyName":"again","capabilities":[]}],"nextApplicationKeyId":"same"}"#,
        r#"{"keys":[],"nextApplicationKeyId":"same"}"#,
    ] {
        let mock = Arc::new(Pages {
            responses: Mutex::new(VecDeque::from([first, repeated])),
            requests: Mutex::new(vec![]),
        });
        let client = Client::new(
            "key-id",
            "secret",
            ClientOptions::new().with_transport(mock.clone()),
        )
        .await
        .unwrap();
        let stream = client.keys().list(Some(2)).unwrap();
        futures_util::pin_mut!(stream);
        assert_eq!(stream.next().await.unwrap().unwrap().key_name, "one");
        let error = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
            .await
            .expect("listing must finish polling")
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
        assert!(format!("{error}").contains("did not advance"));
        assert!(stream.next().await.is_none());
        let requests = mock.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1]["startApplicationKeyId"], "same");
    }
}

#[tokio::test]
async fn delete_by_id_and_not_found() {
    use b2_sdk::types::ApplicationKeyId;
    #[derive(Debug, Default)]
    struct DeleteMock {
        requests: Mutex<Vec<serde_json::Value>>,
    }
    impl HttpTransport for DeleteMock {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let path = req.uri().path();
            let (status, body) = if path.ends_with("b2_authorize_account") {
                (
                    200,
                    include_str!("../src/transport/fixtures/authorize_account_master.json"),
                )
            } else {
                assert_eq!(path, "/b2api/v4/b2_delete_key");
                let body: serde_json::Value = serde_json::from_slice(req.body()).unwrap();
                self.requests.lock().unwrap().push(body.clone());
                if body["applicationKeyId"] == "missing" {
                    (
                        404,
                        r#"{"status":404,"code":"not_found","message":"missing"}"#,
                    )
                } else {
                    (
                        200,
                        r#"{"applicationKeyId":"key-id","keyName":"robot","capabilities":[]}"#,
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
    let mock = Arc::new(DeleteMock::default());
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let removed = client
        .keys()
        .delete(&ApplicationKeyId::new("key-id").unwrap())
        .await
        .unwrap();
    assert_eq!(removed.key_name, "robot");
    let err = client
        .keys()
        .delete(&ApplicationKeyId::new("missing").unwrap())
        .await
        .unwrap_err();
    assert!(err.is_not_found());
    assert_eq!(
        mock.requests.lock().unwrap()[0],
        serde_json::json!({"applicationKeyId":"key-id"})
    );
}

#[test]
fn expiry_maps_null_absent_zero_and_millis() {
    for (field, expected) in [
        (None, None),
        (Some(serde_json::Value::Null), None),
        (Some(serde_json::json!(0)), None),
        (
            Some(serde_json::json!(1671147546259_i64)),
            Some(1671147546259_i64),
        ),
    ] {
        let mut data =
            serde_json::json!({"applicationKeyId":"key-id","keyName":"robot","capabilities":[]});
        if let Some(value) = field {
            data["expirationTimestamp"] = value;
        }
        let key: b2_sdk::keys::Key = serde_json::from_value(data).unwrap();
        assert_eq!(key.expiration_timestamp.map(|v| v.0), expected);
    }
}

#[tokio::test]
async fn list_page_size_zero_rejected_before_request() {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let error = match client.keys().list(Some(0)) {
        Ok(_) => panic!("zero size accepted"),
        Err(e) => e,
    };
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn single_bucket_scope_and_prefix_are_encoded_for_v3() {
    use b2_sdk::types::BucketId;
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let opts = CreateKeyOptions::builder(vec![Capability::ReadFiles])
        .with_bucket_id(BucketId::new("bucket-1").unwrap())
        .with_name_prefix("logs/")
        .build()
        .unwrap();
    client.keys().create("robot", opts).await.unwrap();
    assert_eq!(
        mock.calls.lock().unwrap()[0],
        (
            "/b2api/v3/b2_create_key".into(),
            serde_json::json!({"accountId":"0123456789ab","keyName":"robot","capabilities":["readFiles"],"bucketId":"bucket-1","namePrefix":"logs/"})
        )
    );
}

#[tokio::test]
async fn list_page_defaults_clamps_and_empty_cursor_terminates() {
    use futures_util::StreamExt;
    #[derive(Debug, Default)]
    struct Pages(Mutex<Vec<(String, serde_json::Value)>>);
    impl HttpTransport for Pages {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let path = req.uri().path().to_owned();
            let body = if path.ends_with("b2_authorize_account") {
                include_str!("../src/transport/fixtures/authorize_account_master.json")
            } else {
                let mut calls = self.0.lock().unwrap();
                assert!(calls.len() < 3, "empty cursor must stop pagination");
                calls.push((path, serde_json::from_slice(req.body()).unwrap()));
                r#"{"keys":[{"applicationKeyId":"last","keyName":"last","capabilities":[]}],"nextApplicationKeyId":""}"#
            };
            Box::pin(async move { Ok(Response::new(Bytes::copy_from_slice(body.as_bytes()))) })
        }
    }
    let mock = Arc::new(Pages::default());
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    for (size, expected) in [(None, 1000), (Some(10001), 10000), (Some(10000), 10000)] {
        let keys: Vec<_> = client.keys().list(size).unwrap().collect().await;
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].as_ref().unwrap().key_name, "last");
        let calls = mock.0.lock().unwrap();
        let (path, body) = calls.last().unwrap();
        assert_eq!(path, "/b2api/v4/b2_list_keys");
        assert_eq!(body["maxKeyCount"], expected);
        assert!(body.get("startApplicationKeyId").is_none());
    }
    assert_eq!(mock.0.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn key_operations_are_send() {
    use b2_sdk::types::ApplicationKeyId;
    use futures_util::StreamExt;
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Mock::default())),
    )
    .await
    .unwrap();
    let create_client = client.clone();
    let create = tokio::spawn(async move {
        create_client
            .keys()
            .create(
                "robot",
                CreateKeyOptions::builder(vec![Capability::ReadFiles])
                    .build()
                    .unwrap(),
            )
            .await
    });
    assert!(create.await.unwrap().is_ok());
    let delete_client = client.clone();
    let delete = tokio::spawn(async move {
        delete_client
            .keys()
            .delete(&ApplicationKeyId::new("key-id").unwrap())
            .await
    });
    assert!(delete.await.unwrap().is_ok());
    let stream = client.keys().list(None).unwrap();
    fn assert_send<T: Send>(_: &T) {}
    assert_send(&stream);
    // Drop the stream without polling; the mock does not supply listing pages.
    drop(stream.map(|result| result));
}

#[test]
fn listed_key_ignores_unexpected_secret_and_never_formats_it() {
    let key: b2_sdk::keys::Key = serde_json::from_str(r#"{"applicationKeyId":"key-id","keyName":"robot","capabilities":["readFiles"],"applicationKey":"unexpected-secret-canary"}"#).unwrap();
    assert_eq!(key.application_key_id.as_str(), "key-id");
    assert!(!format!("{key:?}").contains("unexpected-secret-canary"));
}

#[tokio::test]
async fn malformed_creation_response_does_not_expose_secret() {
    #[derive(Debug)]
    struct Malformed;
    impl HttpTransport for Malformed {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let body = if req.uri().path().ends_with("b2_authorize_account") {
                include_str!("../src/transport/fixtures/authorize_account_master.json")
            } else {
                r#"{"applicationKey":"secret-canary", "keyName":42}"#
            };
            Box::pin(async move { Ok(Response::new(Bytes::copy_from_slice(body.as_bytes()))) })
        }
    }
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Malformed)),
    )
    .await
    .unwrap();
    let err = client
        .keys()
        .create("robot", CreateKeyOptions::builder(vec![]).build().unwrap())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), b2_sdk::ErrorKind::Serialization);
    assert!(!format!("{err:?} {err}").contains("secret-canary"));
}

#[test]
fn list_fixture_parses_metadata_without_exposing_secret() {
    let value: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/v4/list_keys_b2.json")).unwrap();
    let key: b2_sdk::keys::Key = serde_json::from_value(value["keys"][0].clone()).unwrap();
    assert_eq!(key.application_key_id.as_str(), "00512f95cf4dcf0000000004y");
    assert_eq!(key.key_name, "all-bucket-key");
    assert_eq!(key.expiration_timestamp, None);
    assert_eq!(
        key.capabilities,
        [
            Capability::ListKeys,
            Capability::WriteKeys,
            Capability::DeleteKeys
        ]
    );
}

#[tokio::test]
async fn blazer_create_fixture_is_parsed() {
    #[derive(Debug)]
    struct Fixture;
    impl HttpTransport for Fixture {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let body = if request.uri().path().ends_with("b2_authorize_account") {
                include_str!("../src/transport/fixtures/authorize_account_master.json")
            } else {
                include_str!("fixtures/v4/create_key_blazer.json")
            };
            Box::pin(async move { Ok(Response::new(Bytes::copy_from_slice(body.as_bytes()))) })
        }
    }
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(Arc::new(Fixture)),
    )
    .await
    .unwrap();
    let created = client
        .keys()
        .create("n", CreateKeyOptions::builder(vec![]).build().unwrap())
        .await
        .unwrap();
    assert_eq!(created.key.application_key_id.as_str(), "k");
    assert_eq!(created.key.key_name, "n");
    assert_eq!(created.application_key.expose(), "s");
    assert_eq!(created.key.expiration_timestamp, None);
}

#[tokio::test]
async fn key_listing_error_is_yielded_once_and_never_restarts() {
    use futures_util::StreamExt;
    #[derive(Debug, Default)]
    struct Failing(Mutex<usize>);
    impl HttpTransport for Failing {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let path = request.uri().path();
            let (status, body) = if path.ends_with("b2_authorize_account") {
                (
                    200,
                    include_str!("../src/transport/fixtures/authorize_account_master.json"),
                )
            } else {
                *self.0.lock().unwrap() += 1;
                (
                    403,
                    r#"{"status":403,"code":"unauthorized","message":"denied"}"#,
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
    let mock = Arc::new(Failing::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let stream = client.keys().list(None).unwrap();
    futures_util::pin_mut!(stream);
    assert_eq!(
        stream.next().await.unwrap().unwrap_err().status(),
        Some(403)
    );
    assert!(stream.next().await.is_none());
    assert_eq!(*mock.0.lock().unwrap(), 1);
}

#[tokio::test]
async fn key_listing_rejects_cycle_through_empty_pages() {
    use futures_util::StreamExt;
    use std::collections::VecDeque;
    #[derive(Debug)]
    struct Pages {
        pages: Mutex<VecDeque<&'static str>>,
    }
    impl HttpTransport for Pages {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let response = if request.uri().path().ends_with("b2_authorize_account") {
                include_str!("../src/transport/fixtures/authorize_account_master.json")
            } else {
                self.pages
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("unexpected listing request")
            };
            Box::pin(async move { Ok(Response::new(Bytes::copy_from_slice(response.as_bytes()))) })
        }
    }
    let mock = Arc::new(Pages {
        pages: Mutex::new(VecDeque::from([
            r#"{"keys":[],"nextApplicationKeyId":"A"}"#,
            r#"{"keys":[],"nextApplicationKeyId":"B"}"#,
            r#"{"keys":[],"nextApplicationKeyId":"C"}"#,
            r#"{"keys":[],"nextApplicationKeyId":"A"}"#,
        ])),
    });
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    let stream = client.keys().list(None).unwrap();
    futures_util::pin_mut!(stream);
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
        .await
        .unwrap();
    let error = result.unwrap().unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    assert!(format!("{error}").contains("did not advance"));
    assert!(stream.next().await.is_none());
    assert!(mock.pages.lock().unwrap().is_empty());
}

#[tokio::test]
async fn key_creation_reports_provider_denial_and_malformed_reads_fail_decoding() {
    use futures_util::StreamExt;

    #[derive(Debug)]
    struct MalformedReads;
    impl HttpTransport for MalformedReads {
        fn execute(
            &self,
            request: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let endpoint = request.uri().path().rsplit('/').next().unwrap();
            let (status, body) = match endpoint {
                "b2_authorize_account" => (
                    200,
                    include_str!("../src/transport/fixtures/authorize_account_master.json"),
                ),
                "b2_create_key" => (403, r#"{"code":"access_denied","message":"denied"}"#),
                "b2_list_keys" => (200, r#"{"keys":null}"#),
                "b2_delete_key" => (200, r#"{"applicationKeyId":42}"#),
                _ => panic!("unexpected {endpoint}"),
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
        ClientOptions::new().with_transport(Arc::new(MalformedReads)),
    )
    .await
    .unwrap();
    let keys = client.keys();
    let error = keys
        .create("denied", CreateKeyOptions::builder(vec![]).build().unwrap())
        .await
        .unwrap_err();
    assert_eq!(
        (error.status(), error.b2_code()),
        (Some(403), Some("access_denied"))
    );
    let pages = keys.list(None).unwrap();
    futures_util::pin_mut!(pages);
    assert_eq!(
        pages.next().await.unwrap().unwrap_err().kind(),
        b2_sdk::ErrorKind::Serialization
    );
    assert!(pages.next().await.is_none());
    let error = keys
        .delete(&ApplicationKeyId::new("key-id").unwrap())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
}
