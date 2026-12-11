#![cfg(all(feature = "simulator", feature = "unstable-data-plane"))]

use b2_sdk::encryption::SseCustomerKey;
use b2_sdk::files::download::DownloadOptions;
use b2_sdk::transport::Simulator;
use b2_sdk::{Client, ClientOptions, UploadOptions};
use bytes::Bytes;
use futures_util::StreamExt;
use std::sync::Arc;

#[tokio::test]
async fn simulator_sse_c_requires_matching_key_on_reads() {
    let sim = Simulator::new();
    let bucket = sim.seed("ssec-read");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let uploaded = client
        .files()
        .upload(
            &bucket,
            "protected",
            Bytes::from_static(b"hello"),
            UploadOptions::default().with_customer_key(SseCustomerKey::new([7; 32])),
        )
        .await
        .unwrap();
    for opts in [
        DownloadOptions::default(),
        DownloadOptions::default().with_sse_customer_key(SseCustomerKey::new([8; 32])),
    ] {
        let error = match client.files().download_by_id(&uploaded.file_id, opts).await {
            Ok(_) => panic!("SSE-C read accepted a missing or wrong key"),
            Err(error) => error,
        };
        assert_eq!(error.status(), Some(403));
        assert_eq!(error.b2_code(), Some("access_denied"));
        assert!(!error.is_retryable());
    }
    let mut reader = client
        .files()
        .download_by_id(
            &uploaded.file_id,
            DownloadOptions::default().with_sse_customer_key(SseCustomerKey::new([7; 32])),
        )
        .await
        .unwrap();
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"hello")
    );
    assert!(reader.next().await.is_none());
}

#[tokio::test]
async fn simulator_sse_c_rejects_wrong_key_on_named_read() {
    let sim = Simulator::new();
    let bucket = sim.seed("ssec-named-read");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    client
        .files()
        .upload(
            &bucket,
            "protected",
            Bytes::from_static(b"hello"),
            UploadOptions::default().with_customer_key(SseCustomerKey::new([7; 32])),
        )
        .await
        .unwrap();
    let name = b2_sdk::types::BucketName::new("ssec-named-read").unwrap();
    let opts = DownloadOptions::default().with_sse_customer_key(SseCustomerKey::new([8; 32]));
    let error = match client
        .files()
        .download_content(&name, "protected", opts)
        .await
    {
        Ok(_) => panic!("SSE-C named read accepted a wrong key"),
        Err(error) => error,
    };
    assert_eq!(error.status(), Some(403));
    assert!(!error.is_retryable());
    let opts = DownloadOptions::default().with_sse_customer_key(SseCustomerKey::new([7; 32]));
    let mut reader = client
        .files()
        .download_content(&name, "protected", opts)
        .await
        .unwrap();
    assert_eq!(
        reader.next().await.unwrap().unwrap(),
        Bytes::from_static(b"hello")
    );
}

#[tokio::test]
async fn simulator_sse_c_rejects_mismatched_protocol_checksum() {
    use b2_sdk::transport::HttpTransport;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let sim = Simulator::new();
    let bucket = sim.seed("ssec-invalid-checksum");
    let request = http::Request::post(format!("/upload/file/{bucket}"))
        .header("authorization", "simulator-upload-token")
        .header("x-bz-file-name", "bad")
        .header("content-type", "text/plain")
        .header("content-length", "3")
        .header(
            "x-bz-content-sha1",
            "a9993e364706816aba3e25717850c26c9cd0d89d",
        )
        .header("x-bz-server-side-encryption-customer-algorithm", "AES256")
        .header(
            "x-bz-server-side-encryption-customer-key",
            STANDARD.encode([7; 32]),
        )
        .header(
            "x-bz-server-side-encryption-customer-key-md5",
            STANDARD.encode([0; 16]),
        )
        .body(Bytes::from_static(b"abc"))
        .unwrap();
    let response = sim.execute(request).await.unwrap();
    assert_eq!(response.status(), http::StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn simulator_sse_c_multipart_parts_require_original_key() {
    use b2_sdk::transport::HttpTransport;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use md5::{Digest, Md5};
    let sim = Simulator::new();
    let bucket = sim.seed("ssec-part-key");
    let key = [7u8; 32];
    let request = http::Request::post("/b2api/v4/b2_start_large_file")
        .header("authorization", "simulator-token")
        .body(Bytes::from(serde_json::json!({
            "bucketId":bucket, "fileName":"large", "contentType":"b2/x-auto",
            "serverSideEncryption":{"mode":"SSE-C","algorithm":"AES256",
                "customerKey":STANDARD.encode(key), "customerKeyMd5":STANDARD.encode(Md5::digest(key))}
        }).to_string())).unwrap();
    let response = sim.execute(request).await.unwrap();
    assert_eq!(response.status(), http::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    let id = body["fileId"].as_str().unwrap();
    for (part_key, expected) in [
        ([8u8; 32], http::StatusCode::FORBIDDEN),
        (key, http::StatusCode::OK),
    ] {
        let request = http::Request::post(format!("/upload/part/{id}"))
            .header("authorization", "simulator-part-token")
            .header("x-bz-part-number", "1")
            .header("content-length", "3")
            .header(
                "x-bz-content-sha1",
                "a9993e364706816aba3e25717850c26c9cd0d89d",
            )
            .header("x-bz-server-side-encryption-customer-algorithm", "AES256")
            .header(
                "x-bz-server-side-encryption-customer-key",
                STANDARD.encode(part_key),
            )
            .header(
                "x-bz-server-side-encryption-customer-key-md5",
                STANDARD.encode(Md5::digest(part_key)),
            )
            .body(Bytes::from_static(b"abc"))
            .unwrap();
        assert_eq!(sim.execute(request).await.unwrap().status(), expected);
    }
}

#[tokio::test]
async fn reused_client_does_not_retain_sse_c_headers() {
    use b2_sdk::transport::{BoxFuture, HttpTransport, RequestBody, TransportError};
    use http::{Request, Response};
    use std::sync::Mutex;
    #[derive(Debug)]
    struct Observe {
        sim: Simulator,
        keyed: Mutex<Vec<bool>>,
    }
    impl HttpTransport for Observe {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.sim.execute(req)
        }
        fn execute_upload(
            &self,
            req: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.keyed.lock().unwrap().push(
                req.headers()
                    .contains_key("x-bz-server-side-encryption-customer-key"),
            );
            self.sim.execute_upload(req)
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("ssec-reused-client");
    let transport = Arc::new(Observe {
        sim,
        keyed: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(transport.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    client
        .files()
        .upload(
            &bucket,
            "keyed",
            Bytes::from_static(b"x"),
            UploadOptions::default().with_customer_key(SseCustomerKey::new([7; 32])),
        )
        .await
        .unwrap();
    client
        .files()
        .upload(
            &bucket,
            "plain",
            Bytes::from_static(b"x"),
            UploadOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(*transport.keyed.lock().unwrap(), [true, false]);
}

#[tokio::test]
async fn simulator_customer_key_and_fingerprints_are_not_debugged() {
    let sim = Simulator::new();
    let bucket = sim.seed("ssec-redaction");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim.clone()))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let file = client
        .files()
        .upload(
            &bucket,
            "protected",
            Bytes::from_static(b"x"),
            UploadOptions::default().with_customer_key(SseCustomerKey::new([7; 32])),
        )
        .await
        .unwrap();
    let diagnostics = format!("{sim:?} {file:?}");
    // Fixed synthetic values independently computed outside the SDK implementation.
    for needle in [
        "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
        "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc",
        "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc",
        "0707070707070707070707070707070707070707070707070707070707070707",
        "y4HAEFCYWuvAXWFTtA1Qpg==",
        "cb81c01050985aebc05d6153b40d50a6",
        "00696ab8d421f816366c137ec66813fd218d5927",
    ] {
        assert!(
            !diagnostics.contains(needle),
            "synthetic secret appeared in diagnostics"
        );
    }
}

#[tokio::test]
async fn keyed_head_by_id_and_name_requires_the_customer_key() {
    let sim = Simulator::new();
    let bucket = sim.seed("ssec-keyed-head");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(sim))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let file = client
        .files()
        .upload(
            &bucket,
            "protected",
            Bytes::from_static(b"hello"),
            UploadOptions::default().with_customer_key(SseCustomerKey::new([7; 32])),
        )
        .await
        .unwrap();
    let bucket_name = b2_sdk::types::BucketName::new("ssec-keyed-head").unwrap();
    let by_id = client
        .files()
        .head_by_id(&file.file_id, Some(SseCustomerKey::new([7; 32])))
        .await
        .unwrap();
    assert_eq!(by_id.content_length, 5);
    assert_eq!(by_id.file_id.as_ref(), Some(&file.file_id));
    let by_name = client
        .files()
        .head_by_name(
            &bucket_name,
            "protected",
            Some(SseCustomerKey::new([7; 32])),
        )
        .await
        .unwrap();
    assert_eq!(by_name.content_length, 5);
    assert_eq!(by_name.file_id.as_ref(), Some(&file.file_id));
    let err = client
        .files()
        .head_by_id(&file.file_id, None)
        .await
        .unwrap_err();
    assert_eq!(err.status(), Some(403));
    assert!(!err.is_retryable());
    let err = client
        .files()
        .head_by_name(
            &bucket_name,
            "protected",
            Some(SseCustomerKey::new([8; 32])),
        )
        .await
        .unwrap_err();
    assert_eq!(err.status(), Some(403));
    assert!(!err.is_retryable());
}

#[tokio::test]
async fn sse_c_wire_on_single_start_and_parts() {
    use b2_sdk::transport::{BoxFuture, HttpTransport, RequestBody, TransportError};
    use http::{Request, Response};
    use std::sync::Mutex;
    const KEY: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
    const CHECKSUM: &str = "y4HAEFCYWuvAXWFTtA1Qpg==";
    #[derive(Debug)]
    struct Observe {
        sim: Simulator,
        seen: Mutex<Vec<(&'static str, bool)>>,
    }
    impl HttpTransport for Observe {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            if req.uri().path().ends_with("b2_start_large_file") {
                let body: serde_json::Value = serde_json::from_slice(req.body()).unwrap();
                let value = &body["serverSideEncryption"];
                let valid = value["mode"] == "SSE-C"
                    && value["algorithm"] == "AES256"
                    && value["customerKey"] == KEY
                    && value["customerKeyMd5"] == CHECKSUM;
                self.seen.lock().unwrap().push(("start", valid));
            }
            self.sim.execute(req)
        }
        fn execute_upload(
            &self,
            req: Request<RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            let headers = req.headers();
            let value = headers.get("x-bz-server-side-encryption-customer-key");
            let md5 = headers.get("x-bz-server-side-encryption-customer-key-md5");
            let valid = headers
                .get("x-bz-server-side-encryption-customer-algorithm")
                .is_some_and(|v| v == "AES256")
                && value.is_some_and(|v| v == KEY && v.is_sensitive())
                && md5.is_some_and(|v| v == CHECKSUM && v.is_sensitive());
            let kind = if req.uri().path().starts_with("/upload/part/") {
                "part"
            } else {
                "single"
            };
            self.seen.lock().unwrap().push((kind, valid));
            self.sim.execute_upload(req)
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("ssec-wire");
    let transport = Arc::new(Observe {
        sim,
        seen: Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(transport.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    client
        .files()
        .upload(
            &bucket,
            "single",
            Bytes::from_static(b"a"),
            UploadOptions::default().with_customer_key(SseCustomerKey::new([7; 32])),
        )
        .await
        .unwrap();
    client
        .files()
        .upload(
            &bucket,
            "large",
            Bytes::from(vec![5; 5_000_001]),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_customer_key(SseCustomerKey::new([7; 32])),
        )
        .await
        .unwrap();
    let seen = transport.seen.lock().unwrap();
    assert_eq!(
        seen.iter()
            .filter(|(kind, valid)| *kind == "single" && *valid)
            .count(),
        1
    );
    assert_eq!(
        seen.iter()
            .filter(|(kind, valid)| *kind == "start" && *valid)
            .count(),
        1
    );
    assert_eq!(
        seen.iter()
            .filter(|(kind, valid)| *kind == "part" && *valid)
            .count(),
        2
    );
    assert!(
        seen.iter().all(|(_, valid)| *valid),
        "invalid encryption wire fields"
    );
}

#[test]
fn response_parse_drops_echoed_customer_key() {
    let mut value: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/v4/upload_file.json")).unwrap();
    value["serverSideEncryption"] = serde_json::json!({"mode":"SSE-C", "algorithm":"AES256",
        "customerKey":"synthetic-customer-key-canary", "customerKeyMd5":"synthetic-fingerprint-canary"});
    let info: b2_sdk::files::FileInfo = serde_json::from_value(value).unwrap();
    let debug = format!("{info:?}");
    assert!(!debug.contains("synthetic-customer-key-canary"));
    assert!(!debug.contains("synthetic-fingerprint-canary"));
}

#[tokio::test]
async fn get_file_info_sends_no_ssec_but_keyed_head_does() {
    use b2_sdk::transport::{BoxFuture, HttpTransport, ResponseBody, TransportError};
    use http::{Method, Request, Response};
    use std::sync::Mutex;
    #[derive(Debug)]
    struct Observe {
        sim: Simulator,
        info_clean: Mutex<Option<bool>>,
        head_sensitive: Mutex<Option<bool>>,
    }
    impl HttpTransport for Observe {
        fn execute(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            if req.uri().path().ends_with("b2_get_file_info") {
                *self.info_clean.lock().unwrap() = Some(
                    !req.headers()
                        .contains_key("x-bz-server-side-encryption-customer-key"),
                );
            }
            self.sim.execute(req)
        }
        fn execute_stream(
            &self,
            req: Request<Bytes>,
        ) -> BoxFuture<'_, Result<Response<ResponseBody>, TransportError>> {
            if req.method() == Method::HEAD {
                let headers = req.headers();
                *self.head_sensitive.lock().unwrap() = Some(
                    headers
                        .get("x-bz-server-side-encryption-customer-key")
                        .is_some_and(|v| v.is_sensitive())
                        && headers
                            .get("x-bz-server-side-encryption-customer-key-md5")
                            .is_some_and(|v| v.is_sensitive()),
                );
            }
            self.sim.execute_stream(req)
        }
        fn execute_upload(
            &self,
            req: Request<b2_sdk::transport::RequestBody>,
        ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
            self.sim.execute_upload(req)
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("ssec-info-wire");
    let transport = Arc::new(Observe {
        sim,
        info_clean: Mutex::new(None),
        head_sensitive: Mutex::new(None),
    });
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(transport.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let file = client
        .files()
        .upload(
            &bucket,
            "protected",
            Bytes::from_static(b"abc"),
            UploadOptions::default().with_customer_key(SseCustomerKey::new([7; 32])),
        )
        .await
        .unwrap();
    client.files().info_by_id(&file.file_id).await.unwrap();
    client
        .files()
        .head_by_id(&file.file_id, Some(SseCustomerKey::new([7; 32])))
        .await
        .unwrap();
    assert_eq!(*transport.info_clean.lock().unwrap(), Some(true));
    assert_eq!(*transport.head_sensitive.lock().unwrap(), Some(true));
}
