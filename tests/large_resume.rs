#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
//! Resume's single-request behavior does not require the unsupported listing endpoints.
use b2_sdk::transport::Simulator;
use b2_sdk::{Client, ClientOptions, UploadOptions};
use bytes::Bytes;
use std::sync::Arc;

#[tokio::test]
async fn resume_ignored_for_small_files() {
    let sim = Simulator::new();
    let bucket = sim.seed("small-with-resume");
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
    let result = client
        .files()
        .upload(
            &bucket,
            "small",
            Bytes::from_static(b"abc"),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 3);
    let calls = sim.calls();
    assert_eq!(calls.get("b2_upload_file"), Some(&1));
    assert_eq!(calls.get("b2_list_unfinished_large_files"), None);
    assert_eq!(calls.get("b2_list_parts"), None);
    assert_eq!(calls.get("b2_start_large_file"), None);
}

#[derive(Debug)]
struct NoUnfinished {
    sim: Simulator,
    lookups: std::sync::Mutex<Vec<serde_json::Value>>,
}
impl b2_sdk::transport::HttpTransport for NoUnfinished {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        if request
            .uri()
            .path()
            .ends_with("b2_list_unfinished_large_files")
        {
            self.lookups
                .lock()
                .unwrap()
                .push(serde_json::from_slice(request.body()).unwrap());
            return Box::pin(async {
                Ok(http::Response::new(Bytes::from_static(
                    br#"{"files":[],"nextFileId":""}"#,
                )))
            });
        }
        self.sim.execute(request)
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        self.sim.execute_upload(request)
    }
}

#[tokio::test]
async fn resume_without_unfinished_starts_new() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-none");
    let transport = Arc::new(NoUnfinished {
        sim: sim.clone(),
        lookups: std::sync::Mutex::new(Vec::new()),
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
    let result = client
        .files()
        .upload(
            &bucket,
            "exact-name",
            Bytes::from(vec![7; 5_000_001]),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
    let lookups = transport.lookups.lock().unwrap();
    assert_eq!(lookups.len(), 1);
    assert_eq!(lookups[0]["bucketId"], serde_json::json!(bucket));
    assert_eq!(lookups[0]["namePrefix"], "exact-name");
    assert_eq!(lookups[0]["maxFileCount"], 100);
    let calls = sim.calls();
    assert_eq!(calls.get("b2_start_large_file"), Some(&1));
    assert_eq!(calls.get("b2_list_parts"), None);
}

#[derive(Debug)]
struct UnfinishedListing {
    sim: Simulator,
    pages: std::sync::Mutex<std::collections::VecDeque<serde_json::Value>>,
    requests: std::sync::Mutex<Vec<serde_json::Value>>,
}
impl b2_sdk::transport::HttpTransport for UnfinishedListing {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        if request
            .uri()
            .path()
            .ends_with("b2_list_unfinished_large_files")
        {
            self.requests
                .lock()
                .unwrap()
                .push(serde_json::from_slice(request.body()).unwrap());
            let page = self
                .pages
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected listing page");
            return Box::pin(async move { Ok(http::Response::new(Bytes::from(page.to_string()))) });
        }
        self.sim.execute(request)
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        self.sim.execute_upload(request)
    }
}

#[tokio::test]
async fn resume_multiple_unfinished_same_name_fails_cancels_none() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-duplicate");
    let first_page = serde_json::from_str(include_str!(
        "fixtures/synthetic/resume/unfinished-page-1.json"
    ))
    .unwrap();
    let second_page = serde_json::from_str(include_str!(
        "fixtures/synthetic/resume/unfinished-page-2.json"
    ))
    .unwrap();
    let transport = Arc::new(UnfinishedListing {
        sim: sim.clone(),
        pages: std::sync::Mutex::new(std::collections::VecDeque::from([first_page, second_page])),
        requests: std::sync::Mutex::new(Vec::new()),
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
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(error.to_string().contains("id-one"));
    assert!(error.to_string().contains("id-two"));
    let requests = transport.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1]["startFileId"], "next-page");
    let calls = sim.calls();
    assert_eq!(calls.get("b2_cancel_large_file"), None);
    assert_eq!(calls.get("b2_start_large_file"), None);
    assert_eq!(calls.get("b2_upload_part"), None);
}

#[derive(Debug)]
struct MismatchedPart {
    sim: Simulator,
    part_number: u32,
    calls: std::sync::Mutex<Vec<String>>,
}
impl b2_sdk::transport::HttpTransport for MismatchedPart {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        let path = request.uri().path().to_owned();
        self.calls.lock().unwrap().push(path.clone());
        let result = if path.ends_with("b2_list_unfinished_large_files") {
            Some(
                serde_json::json!({"files":[{"fileName":"target","fileId":"unfinished-id","serverSideEncryption":{"mode":"none","algorithm":null},"fileInfo":{},"contentType":"b2/x-auto"}],"nextFileId":null}),
            )
        } else if path.ends_with("b2_list_parts") {
            Some(
                serde_json::json!({"parts":[{"fileId":"unfinished-id","partNumber":self.part_number,"contentLength":5000000,"contentSha1":"0000000000000000000000000000000000000000"}],"nextPartNumber":null}),
            )
        } else {
            None
        };
        if let Some(value) = result {
            return Box::pin(
                async move { Ok(http::Response::new(Bytes::from(value.to_string()))) },
            );
        }
        self.sim.execute(request)
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        self.sim.execute_upload(request)
    }
}

#[tokio::test]
async fn resume_mismatched_part_fails_checksum_mismatch() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-mismatch");
    let transport = Arc::new(MismatchedPart {
        sim: sim.clone(),
        part_number: 1,
        calls: std::sync::Mutex::new(Vec::new()),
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
    let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let source = CountedReplayable {
        bytes: Bytes::from(vec![1; 5_000_001]),
        opens: opens.clone(),
    };
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            source,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert_eq!(
        opens.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "refuse the mismatched part during preflight, before reopening the upload source"
    );
    let calls = transport.calls.lock().unwrap();
    assert!(calls.iter().any(|path| path.ends_with("b2_list_parts")));
    assert!(
        !calls
            .iter()
            .any(|path| path.ends_with("b2_cancel_large_file"))
    );
    assert_eq!(sim.calls().get("b2_upload_part"), None);
    assert_eq!(sim.calls().get("b2_start_large_file"), None);
}

#[derive(Debug)]
struct ResumeExisting {
    sim: Simulator,
    file_id: String,
    encryption_mode: String,
    content_type: String,
    file_info: serde_json::Value,
    legal_hold: serde_json::Value,
    secure_parts: std::sync::atomic::AtomicUsize,
    finish_bodies: std::sync::Mutex<Vec<serde_json::Value>>,
}
impl b2_sdk::transport::HttpTransport for ResumeExisting {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        let path = request.uri().path();
        let value = if path.ends_with("b2_list_unfinished_large_files") {
            Some(
                serde_json::json!({"files":[{"fileName":"target","fileId":self.file_id,"serverSideEncryption":{"mode":self.encryption_mode,"algorithm":"AES256","customerKeyMd5":"y4HAEFCYWuvAXWFTtA1Qpg=="},"fileInfo":self.file_info,"contentType":self.content_type,"legalHold":self.legal_hold,"fileRetention":{"isClientAuthorizedToRead":true,"value":{"mode":"governance","retainUntilTimestamp":1900000000000i64}}}],"nextFileId":null}),
            )
        } else if path.ends_with("b2_list_parts") {
            Some(
                serde_json::json!({"parts":[{"fileId":self.file_id,"partNumber":1,"contentLength":5000000,"contentSha1":"3156039fd71e182ec1edcddda5c0071339cc4d5e"}],"nextPartNumber":null}),
            )
        } else {
            None
        };
        if let Some(value) = value {
            return Box::pin(
                async move { Ok(http::Response::new(Bytes::from(value.to_string()))) },
            );
        }
        if path.ends_with("b2_finish_large_file") {
            self.finish_bodies
                .lock()
                .unwrap()
                .push(serde_json::from_slice(request.body()).unwrap());
        }
        self.sim.execute(request)
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        if request
            .headers()
            .contains_key("x-bz-server-side-encryption-customer-key")
        {
            assert_eq!(
                request.headers()["x-bz-server-side-encryption-customer-key-md5"],
                "y4HAEFCYWuvAXWFTtA1Qpg=="
            );
            self.secure_parts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        self.sim.execute_upload(request)
    }
}

async fn assert_resume_existing(
    encryption_mode: &str,
    content_type: &str,
    sse_key: Option<b2_sdk::encryption::SseCustomerKey>,
    legal_hold: Option<b2_sdk::types::LegalHold>,
    retention: bool,
    include_sha: bool,
) {
    use b2_sdk::transport::HttpTransport;
    let sim = Simulator::new();
    let bucket = sim.seed("resume-real-parts");
    let mut file_info = serde_json::json!({});
    if sse_key.is_some() {
        file_info["sse_c_key_id"] = serde_json::json!("key-label");
    }
    if include_sha {
        file_info["large_file_sha1"] =
            serde_json::json!("0b1c80fbc690be23701f18f88d440ceb491130a1");
    }
    let request = http::Request::builder()
        .method("POST")
        .uri("/b2api/v4/b2_start_large_file")
        .header("authorization", "simulator-token")
        .body(Bytes::from(
            serde_json::json!({
                "bucketId": bucket,
                "fileName": "target",
                "contentType": "b2/x-auto",
                "fileInfo": file_info,
            })
            .to_string(),
        ))
        .unwrap();
    let response = sim.execute(request).await.unwrap();
    assert!(response.status().is_success());
    let file_id = serde_json::from_slice::<serde_json::Value>(response.body()).unwrap()["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let request = http::Request::builder()
        .method("POST")
        .uri(format!("/upload/part/{file_id}"))
        .header("authorization", "simulator-part-token")
        .header("x-bz-part-number", "1")
        .header("content-length", "5000000")
        .header(
            "x-bz-content-sha1",
            "3156039fd71e182ec1edcddda5c0071339cc4d5e",
        )
        .body(Bytes::from(vec![1; 5_000_000]))
        .unwrap();
    assert!(sim.execute(request).await.unwrap().status().is_success());
    let transport = Arc::new(ResumeExisting {
        sim: sim.clone(),
        file_id: file_id.clone(),
        encryption_mode: encryption_mode.to_owned(),
        content_type: content_type.to_owned(),
        file_info,
        legal_hold: serde_json::json!({"isClientAuthorizedToRead":true,"value":"on"}),
        secure_parts: std::sync::atomic::AtomicUsize::new(0),
        finish_bodies: std::sync::Mutex::new(Vec::new()),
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
    let mut source = vec![1; 5_000_000];
    source.push(3);
    let expect_secure = sse_key.is_some();
    let mut options = UploadOptions::default()
        .with_part_size(5_000_000)
        .with_resume(true);
    if let Some(key) = sse_key {
        options = options.with_customer_key(key);
    }
    if let Some(hold) = legal_hold {
        options = options.with_legal_hold(hold);
    }
    if retention {
        options = options.with_retention(b2_sdk::files::retention::FileRetention::new(
            b2_sdk::types::RetentionMode::Governance,
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_900_000_000_000),
        ));
    }
    let result = client
        .files()
        .upload(&bucket, "target", Bytes::from(source), options)
        .await
        .unwrap();
    assert_eq!(result.file_id.as_str(), file_id);
    assert_eq!(result.content_sha1, b2_sdk::types::ContentSha1::None);
    assert_eq!(
        result.file_info.contains_key("large_file_sha1"),
        include_sha
    );
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::UploadVerification::Unavailable
    );
    assert_eq!(
        transport
            .secure_parts
            .load(std::sync::atomic::Ordering::SeqCst),
        usize::from(expect_secure)
    );
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&2));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
    let finish = transport.finish_bodies.lock().unwrap();
    assert_eq!(finish.len(), 1);
    assert!(finish[0].get("fileRetention").is_none());
    assert!(finish[0].get("legalHold").is_none());
    assert_eq!(
        finish[0]["partSha1Array"],
        serde_json::json!([
            "3156039fd71e182ec1edcddda5c0071339cc4d5e",
            "9842926af7ca0a8cca12604f945414f07b01e13d"
        ])
    );
}

#[tokio::test]
async fn resume_uploads_only_missing_and_finishes_ordered() {
    assert_resume_existing("none", "b2/x-auto", None, None, false, false).await;
}
#[tokio::test]
async fn resume_inherits_bucket_sse_b2() {
    assert_resume_existing("SSE-B2", "b2/x-auto", None, None, false, false).await;
}
#[tokio::test]
async fn resume_accepts_resolved_content_type() {
    assert_resume_existing("none", "video/mp4", None, None, false, false).await;
}

#[tokio::test]
async fn resume_sse_c_matching_id() {
    let id = b2_sdk::encryption::KeyId::new("key-label").unwrap();
    let key = b2_sdk::encryption::SseCustomerKey::new([7; 32])
        .with_key_id(id)
        .unwrap();
    assert_resume_existing("SSE-C", "b2/x-auto", Some(key), None, false, false).await;
}

#[tokio::test]
async fn resume_matching_legal_hold_succeeds() {
    assert_resume_existing(
        "none",
        "b2/x-auto",
        None,
        Some(b2_sdk::types::LegalHold::On),
        false,
        false,
    )
    .await;
}

#[tokio::test]
async fn resume_matching_retention_succeeds() {
    assert_resume_existing("none", "b2/x-auto", None, None, true, false).await;
}

#[tokio::test]
async fn resume_same_options_with_sdk_info_keys_succeeds_without_whole_file_verification() {
    assert_resume_existing("SSE-C", "b2/x-auto", Some(resume_key()), None, false, true).await;
}

#[tokio::test]
async fn resume_extra_part_fails_invalid_config() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-extra");
    let transport = Arc::new(MismatchedPart {
        sim: sim.clone(),
        part_number: 3,
        calls: std::sync::Mutex::new(Vec::new()),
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
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(error.to_string().contains("beyond"));
    assert_eq!(sim.calls().get("b2_upload_part"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[derive(Debug)]
struct KnownSinglePass {
    bytes: Bytes,
    opens: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}
impl b2_sdk::UploadBody for KnownSinglePass {
    fn len(&self) -> Option<u64> {
        Some(self.bytes.len() as u64)
    }
    fn replayable(&self) -> bool {
        false
    }
    fn open(
        &self,
    ) -> b2_sdk::transport::BoxFuture<'_, Result<b2_sdk::transport::RequestBody, std::io::Error>>
    {
        self.opens.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let data = self.bytes.clone();
        Box::pin(async move {
            Ok(
                Box::pin(futures_util::stream::once(async move { Ok(data) }))
                    as b2_sdk::transport::RequestBody,
            )
        })
    }
}

#[tokio::test]
async fn resume_nonreplayable_matching_upload_fails_without_effects() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-nonreplayable");
    let transport = Arc::new(MismatchedPart {
        sim: sim.clone(),
        part_number: 1,
        calls: std::sync::Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let body = KnownSinglePass {
        bytes: Bytes::from(vec![1; 5_000_001]),
        opens: opens.clone(),
    };
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            body,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(sim.calls().get("b2_upload_part"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
    assert_eq!(sim.calls().get("b2_start_large_file"), None);
}

#[tokio::test]
async fn resume_unknown_large_matching_upload_fails_without_effects() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-unknown-large");
    let transport = Arc::new(MismatchedPart {
        sim: sim.clone(),
        part_number: 1,
        calls: std::sync::Mutex::new(Vec::new()),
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
    let stream = b2_sdk::UploadStream::new(futures_util::stream::once(async {
        Ok(Bytes::from(vec![1; 5_000_001]))
    }));
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            stream,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(
        error
            .to_string()
            .contains("resuming an unfinished upload requires a known-length replayable source"),
        "{error}"
    );
    assert!(
        transport
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.ends_with("b2_list_unfinished_large_files"))
    );
    assert_eq!(sim.calls().get("b2_upload_part"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
    assert_eq!(sim.calls().get("b2_start_large_file"), None);
}

#[tokio::test]
async fn resume_unknown_short_ignores_resume() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-unknown-small");
    let transport = Arc::new(MismatchedPart {
        sim: sim.clone(),
        part_number: 1,
        calls: std::sync::Mutex::new(Vec::new()),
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
    let stream = b2_sdk::UploadStream::new(futures_util::stream::once(async {
        Ok(Bytes::from_static(b"abc"))
    }));
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            stream,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 3);
    assert!(
        !transport
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.ends_with("b2_list_unfinished_large_files"))
    );
    assert_eq!(sim.calls().get("b2_upload_file"), Some(&1));
}

#[tokio::test]
async fn resume_new_upload_failure_preserves_parts() {
    let sim = Simulator::new().with_failures(vec![b2_sdk::transport::ScriptedFailure::new(
        "b2_upload_part",
        1,
        400,
        "bad_request",
        "test failure",
    )]);
    let bucket = sim.seed("resume-preserve-new");
    let transport = Arc::new(NoUnfinished {
        sim: sim.clone(),
        lookups: std::sync::Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1)
                .with_resume(true),
        )
        .await
        .unwrap_err();
    assert!(error.status().is_some());
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[tokio::test]
async fn sse_c_single_upload_records_key_id() {
    let sim = Simulator::new();
    let bucket = sim.seed("single-sse-key-id");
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
    let id = b2_sdk::encryption::KeyId::new("key label").unwrap();
    let key = b2_sdk::encryption::SseCustomerKey::new([7; 32])
        .with_key_id(id)
        .unwrap();
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from_static(b"abc"),
            UploadOptions::default().with_customer_key(key),
        )
        .await
        .unwrap();
    assert_eq!(
        result.file_info.get("sse_c_key_id").map(String::as_str),
        Some("key label")
    );
}

#[test]
fn key_id_validation_rejects_controls_and_key_material() {
    use b2_sdk::encryption::{KeyId, SseCustomerKey};
    assert!(KeyId::new("").is_err());
    assert!(KeyId::new("line\nbreak").is_err());
    assert!(KeyId::new("normal-label").is_ok());
    let encoded_key = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
    let id = KeyId::new(encoded_key).unwrap();
    assert!(SseCustomerKey::new([7; 32]).with_key_id(id).is_err());
    for encoded_digest in [
        "y4HAEFCYWuvAXWFTtA1Qpg==",
        "cb81c01050985aebc05d6153b40d50a6",
    ] {
        let id = KeyId::new(encoded_digest).unwrap();
        let error = SseCustomerKey::new([7; 32]).with_key_id(id).unwrap_err();
        assert!(error.to_string().contains("must not contain key material"));
    }
}

#[test]
fn key_id_allows_distinct_case_sensitive_base64() {
    let id =
        b2_sdk::encryption::KeyId::new("bwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=").unwrap();
    assert!(
        b2_sdk::encryption::SseCustomerKey::new([7; 32])
            .with_key_id(id)
            .is_ok()
    );
}

#[derive(Debug)]
struct SseListing {
    sim: Simulator,
    stored_id: Option<&'static str>,
    reported_md5: Option<&'static str>,
    calls: std::sync::Mutex<Vec<String>>,
}
impl b2_sdk::transport::HttpTransport for SseListing {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        let path = request.uri().path().to_owned();
        self.calls.lock().unwrap().push(path.clone());
        let value = if path.ends_with("b2_list_unfinished_large_files") {
            Some(
                serde_json::json!({"files":[{"fileName":"target","fileId":"existing-id","serverSideEncryption":{"mode":"SSE-C","algorithm":"AES256","customerKeyMd5":self.reported_md5},"fileInfo":self.stored_id.map(|id| serde_json::json!({"sse_c_key_id":id})).unwrap_or_else(|| serde_json::json!({}))}],"nextFileId":null}),
            )
        } else {
            None
        };
        if let Some(value) = value {
            return Box::pin(
                async move { Ok(http::Response::new(Bytes::from(value.to_string()))) },
            );
        }
        self.sim.execute(request)
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        self.sim.execute_upload(request)
    }
}

async fn assert_sse_resume_rejected(
    key: Option<b2_sdk::encryption::SseCustomerKey>,
    stored_id: Option<&'static str>,
    md5: Option<&'static str>,
) {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-sse-reject");
    let transport = Arc::new(SseListing {
        sim: sim.clone(),
        stored_id,
        reported_md5: md5,
        calls: std::sync::Mutex::new(Vec::new()),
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
    let mut options = UploadOptions::default()
        .with_part_size(5_000_000)
        .with_resume(true);
    if let Some(key) = key {
        options = options.with_customer_key(key);
    }
    let error = client
        .files()
        .upload(&bucket, "target", Bytes::from(vec![1; 5_000_001]), options)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    let text = format!("{error:?} {error}");
    assert!(!text.contains("BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc="));
    assert!(!text.contains("y4HAEFCYWuvAXWFTtA1Qpg=="));
    let calls = transport.calls.lock().unwrap();
    assert!(
        !calls
            .iter()
            .any(|p| p.ends_with("b2_list_parts") || p.ends_with("b2_cancel_large_file"))
    );
    assert_eq!(sim.calls().get("b2_upload_part"), None);
}
fn resume_key() -> b2_sdk::encryption::SseCustomerKey {
    b2_sdk::encryption::SseCustomerKey::new([7; 32])
        .with_key_id(b2_sdk::encryption::KeyId::new("key-label").unwrap())
        .unwrap()
}
#[tokio::test]
async fn resume_sse_c_without_key_fails() {
    assert_sse_resume_rejected(None, Some("key-label"), None).await;
}
#[tokio::test]
async fn resume_sse_c_missing_id_fails() {
    assert_sse_resume_rejected(Some(resume_key()), None, None).await;
}
#[tokio::test]
async fn resume_sse_c_mismatched_id_fails() {
    assert_sse_resume_rejected(Some(resume_key()), Some("other"), None).await;
}
#[tokio::test]
async fn resume_sse_c_reported_md5_mismatch_fails() {
    assert_sse_resume_rejected(
        Some(resume_key()),
        Some("key-label"),
        Some("wrong-checksum"),
    )
    .await;
}

#[derive(Debug)]
struct WrongWholeChecksum {
    sim: Simulator,
}
impl b2_sdk::transport::HttpTransport for WrongWholeChecksum {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        let path = request.uri().path();
        let value = if path.ends_with("b2_list_unfinished_large_files") {
            Some(
                serde_json::json!({"files":[{"fileName":"target","fileId":"existing-id","serverSideEncryption":{"mode":"none","algorithm":null},"fileInfo":{"large_file_sha1":"0000000000000000000000000000000000000000"}}],"nextFileId":null}),
            )
        } else if path.ends_with("b2_list_parts") {
            Some(serde_json::json!({"parts":[],"nextPartNumber":null}))
        } else {
            None
        };
        if let Some(value) = value {
            return Box::pin(
                async move { Ok(http::Response::new(Bytes::from(value.to_string()))) },
            );
        }
        self.sim.execute(request)
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        self.sim.execute_upload(request)
    }
}
#[tokio::test]
async fn resume_rejects_mismatched_stored_whole_file_sha1() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-whole-mismatch");
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(WrongWholeChecksum { sim: sim.clone() }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert_eq!(sim.calls().get("b2_get_upload_part_url"), None);
    assert_eq!(sim.calls().get("b2_upload_part"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[derive(Debug)]
struct LockListing {
    sim: Simulator,
    hold: serde_json::Value,
    retention: serde_json::Value,
    calls: std::sync::Mutex<Vec<String>>,
}
impl b2_sdk::transport::HttpTransport for LockListing {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        let path = request.uri().path().to_owned();
        self.calls.lock().unwrap().push(path.clone());
        let value = if path.ends_with("b2_list_unfinished_large_files") {
            Some(
                serde_json::json!({"files":[{"fileName":"target","fileId":"existing-id","serverSideEncryption":{"mode":"none","algorithm":null},"fileInfo":{},"contentType":"video/mp4","legalHold":self.hold,"fileRetention":self.retention}],"nextFileId":null}),
            )
        } else {
            None
        };
        if let Some(value) = value {
            return Box::pin(
                async move { Ok(http::Response::new(Bytes::from(value.to_string()))) },
            );
        }
        self.sim.execute(request)
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        self.sim.execute_upload(request)
    }
}
async fn assert_lock_resume_rejected(
    hold: serde_json::Value,
    retention: serde_json::Value,
    options: UploadOptions,
) -> b2_sdk::Error {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-lock-reject");
    let transport = Arc::new(LockListing {
        sim: sim.clone(),
        hold,
        retention,
        calls: std::sync::Mutex::new(Vec::new()),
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
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(vec![1; 5_000_001]),
            options.with_part_size(5_000_000).with_resume(true),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(
        !transport
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.ends_with("b2_list_parts") || p.ends_with("b2_cancel_large_file"))
    );
    assert_eq!(sim.calls().get("b2_upload_part"), None);
    assert_eq!(sim.calls().get("b2_start_large_file"), None);
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    error
}
#[tokio::test]
async fn resume_rejects_legal_hold_mismatch() {
    assert_lock_resume_rejected(
        serde_json::json!({"isClientAuthorizedToRead":true,"value":"off"}),
        serde_json::Value::Null,
        UploadOptions::default().with_legal_hold(b2_sdk::types::LegalHold::On),
    )
    .await;
}
#[tokio::test]
async fn resume_rejects_retention_mismatch() {
    let retention = b2_sdk::files::retention::FileRetention::new(
        b2_sdk::types::RetentionMode::Governance,
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_900_000_000_000),
    );
    assert_lock_resume_rejected(serde_json::Value::Null, serde_json::json!({"isClientAuthorizedToRead":true,"value":{"mode":"compliance","retainUntilTimestamp":1900000000000i64}}),
        UploadOptions::default().with_retention(retention)).await;
}
#[tokio::test]
async fn resume_rejects_same_mode_different_retention_timestamp() {
    let expected = b2_sdk::files::retention::FileRetention::new(
        b2_sdk::types::RetentionMode::Governance,
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_900_000_000_000),
    );
    let error = assert_lock_resume_rejected(serde_json::Value::Null, serde_json::json!({"isClientAuthorizedToRead":true,"value":{"mode":"governance","retainUntilTimestamp":1900000000001i64}}), UploadOptions::default().with_retention(expected)).await;
    assert!(
        error
            .to_string()
            .contains("unfinished retention does not match")
    );
}

#[tokio::test]
async fn resume_rejects_unreadable_retention() {
    let expected = b2_sdk::files::retention::FileRetention::new(
        b2_sdk::types::RetentionMode::Governance,
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_900_000_000_000),
    );
    let error = assert_lock_resume_rejected(serde_json::Value::Null, serde_json::json!({"isClientAuthorizedToRead":false,"value":{"mode":"governance","retainUntilTimestamp":1900000000000i64}}), UploadOptions::default().with_retention(expected)).await;
    assert!(
        error
            .to_string()
            .contains("unfinished retention does not match")
    );
}

#[tokio::test]
async fn resume_rejects_unreadable_legal_hold() {
    assert_lock_resume_rejected(
        serde_json::json!({"isClientAuthorizedToRead":false,"value":null}),
        serde_json::Value::Null,
        UploadOptions::default().with_legal_hold(b2_sdk::types::LegalHold::On),
    )
    .await;
}

#[derive(Debug)]
struct HugeReadFailure;
impl b2_sdk::UploadBody for HugeReadFailure {
    fn len(&self) -> Option<u64> {
        Some(5_000_000_001)
    }
    fn replayable(&self) -> bool {
        true
    }
    fn open(
        &self,
    ) -> b2_sdk::transport::BoxFuture<'_, Result<b2_sdk::transport::RequestBody, std::io::Error>>
    {
        Box::pin(async {
            Ok(Box::pin(futures_util::stream::once(async {
                Err(std::io::Error::other("test source failure"))
            })) as b2_sdk::transport::RequestBody)
        })
    }
}
#[derive(Debug)]
struct PagedParts {
    sim: Simulator,
    part_requests: std::sync::Mutex<Vec<serde_json::Value>>,
}
impl b2_sdk::transport::HttpTransport for PagedParts {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        let path = request.uri().path();
        let value = if path.ends_with("b2_list_unfinished_large_files") {
            Some(
                serde_json::json!({"files":[{"fileName":"target","fileId":"existing-id","serverSideEncryption":{"mode":"none","algorithm":null},"fileInfo":{}}],"nextFileId":null}),
            )
        } else if path.ends_with("b2_list_parts") {
            let input: serde_json::Value = serde_json::from_slice(request.body()).unwrap();
            let start = input["startPartNumber"].as_u64().unwrap();
            self.part_requests.lock().unwrap().push(input);
            let page = match start {
                1 => include_str!("fixtures/synthetic/resume/parts-page-1.json"),
                1001 => include_str!("fixtures/synthetic/resume/parts-page-2.json"),
                _ => panic!("unexpected parts cursor {start}"),
            };
            Some(serde_json::from_str(page).unwrap())
        } else {
            None
        };
        if let Some(value) = value {
            return Box::pin(
                async move { Ok(http::Response::new(Bytes::from(value.to_string()))) },
            );
        }
        self.sim.execute(request)
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        self.sim.execute_upload(request)
    }
}
#[tokio::test]
async fn resume_paginates_list_parts() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-paged-parts");
    let transport = Arc::new(PagedParts {
        sim: sim.clone(),
        part_requests: std::sync::Mutex::new(Vec::new()),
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
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            HugeReadFailure,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await;
    assert!(result.is_err());
    let requests = transport.part_requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["startPartNumber"], 1);
    assert_eq!(requests[1]["startPartNumber"], 1001);
    assert_eq!(sim.calls().get("b2_upload_part"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[derive(Debug)]
struct StalledNewResume {
    inner: NoUnfinished,
    started: tokio::sync::Notify,
    cancelled: tokio::sync::Notify,
}
impl b2_sdk::transport::HttpTransport for StalledNewResume {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        if request.uri().path().ends_with("b2_cancel_large_file") {
            self.cancelled.notify_one();
        }
        b2_sdk::transport::HttpTransport::execute(&self.inner, request)
    }
    fn execute_upload(
        &self,
        _request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        self.started.notify_one();
        Box::pin(std::future::pending())
    }
}
#[tokio::test]
async fn resume_drop_preserves_new_unfinished_upload() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-drop-preserve");
    let transport = Arc::new(StalledNewResume {
        inner: NoUnfinished {
            sim: sim.clone(),
            lookups: std::sync::Mutex::new(Vec::new()),
        },
        started: tokio::sync::Notify::new(),
        cancelled: tokio::sync::Notify::new(),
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
    let task = tokio::spawn(async move {
        client
            .files()
            .upload(
                &bucket,
                "target",
                Bytes::from(vec![1; 5_000_001]),
                UploadOptions::default()
                    .with_part_size(5_000_000)
                    .with_resume(true),
            )
            .await
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        transport.started.notified(),
    )
    .await
    .expect("part did not start");
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(100),
            transport.cancelled.notified()
        )
        .await
        .is_err()
    );
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[tokio::test]
async fn sse_c_reserved_info_conflict_rejected_before_upload() {
    let sim = Simulator::new();
    let bucket = sim.seed("ssec-info-conflict");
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
    let before = sim.calls();
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from_static(b"abc"),
            UploadOptions::default()
                .with_customer_key(resume_key())
                .with_file_info("SSE_C_KEY_ID", "different"),
        )
        .await;
    assert!(matches!(result, Err(ref e) if e.kind() == b2_sdk::ErrorKind::InvalidConfig));
    assert_eq!(sim.calls(), before);
}
#[tokio::test]
async fn sse_c_key_id_counts_toward_file_info_limit() {
    let sim = Simulator::new();
    let bucket = sim.seed("ssec-info-limit");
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
    let mut options = UploadOptions::default().with_customer_key(resume_key());
    for n in 0..10 {
        options = options.with_file_info(format!("field-{n}"), "value");
    }
    let before = sim.calls();
    let result = client
        .files()
        .upload(&bucket, "target", Bytes::from_static(b"abc"), options)
        .await;
    assert!(matches!(result, Err(ref e) if e.kind() == b2_sdk::ErrorKind::InvalidConfig));
    assert_eq!(sim.calls(), before);
}
#[tokio::test]
async fn sse_c_key_id_counts_toward_secure_header_limit() {
    let sim = Simulator::new();
    let bucket = sim.seed("ssec-header-limit");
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
    let id = b2_sdk::encryption::KeyId::new("x".repeat(2048)).unwrap();
    let key = b2_sdk::encryption::SseCustomerKey::new([7; 32])
        .with_key_id(id)
        .unwrap();
    let before = sim.calls();
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from_static(b"abc"),
            UploadOptions::default().with_customer_key(key),
        )
        .await;
    assert!(matches!(result, Err(ref e) if e.kind() == b2_sdk::ErrorKind::InvalidConfig));
    assert_eq!(sim.calls(), before);
}

#[derive(Debug)]
struct FailingSinglePass;
impl b2_sdk::UploadBody for FailingSinglePass {
    fn len(&self) -> Option<u64> {
        Some(5_000_001)
    }
    fn replayable(&self) -> bool {
        false
    }
    fn open(
        &self,
    ) -> b2_sdk::transport::BoxFuture<'_, Result<b2_sdk::transport::RequestBody, std::io::Error>>
    {
        Box::pin(async {
            Ok(Box::pin(futures_util::stream::iter(vec![
                Ok(Bytes::from(vec![7; 5_000_000])),
                Err(std::io::Error::other("single-pass source failed")),
            ])) as b2_sdk::transport::RequestBody)
        })
    }
}

#[tokio::test]
async fn fresh_single_pass_resume_failure_cancels_and_can_be_retried() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-fresh-single-pass-failure");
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
    let options = UploadOptions::default()
        .with_part_size(5_000_000)
        .with_concurrency(1)
        .with_resume(true);
    let error = client
        .files()
        .upload(&bucket, "target", FailingSinglePass, options.clone())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert!(!error.to_string().contains("unfinished file ID"));
    assert!(!error.to_string().contains("cleanup failed"));
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    let body = KnownSinglePass {
        bytes: Bytes::from(vec![7; 5_000_001]),
        opens: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    let result = client
        .files()
        .upload(&bucket, "target", body, options)
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[derive(Debug)]
struct StallCancel {
    sim: Simulator,
    cancellations: std::sync::atomic::AtomicUsize,
}
impl b2_sdk::transport::HttpTransport for StallCancel {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        if request.uri().path().ends_with("b2_cancel_large_file") {
            self.cancellations
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return Box::pin(std::future::pending());
        }
        b2_sdk::transport::HttpTransport::execute(&self.sim, request)
    }
    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        b2_sdk::transport::HttpTransport::execute_upload(&self.sim, request)
    }
}

async fn assert_cancel_timeout_reports_orphan(unknown: bool) {
    let sim = Simulator::new();
    let bucket = sim.seed(if unknown {
        "resume-unknown-timeout"
    } else {
        "resume-known-timeout"
    });
    let transport = Arc::new(StallCancel {
        sim: sim.clone(),
        cancellations: std::sync::atomic::AtomicUsize::new(0),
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
    let options = UploadOptions::default()
        .with_part_size(5_000_000)
        .with_concurrency(1)
        .with_resume(true);
    let start = tokio::time::Instant::now();
    let error = if unknown {
        client
            .files()
            .upload(
                &bucket,
                "target",
                b2_sdk::UploadStream::new(failing_unknown_stream()),
                options,
            )
            .await
            .unwrap_err()
    } else {
        client
            .files()
            .upload(&bucket, "target", FailingSinglePass, options)
            .await
            .unwrap_err()
    };
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert_eq!(start.elapsed(), std::time::Duration::from_secs(30));
    assert_eq!(
        transport
            .cancellations
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    let response = client
        .post_json(
            "b2_list_unfinished_large_files",
            Bytes::from(serde_json::json!({"bucketId":bucket}).to_string()),
        )
        .await
        .unwrap();
    let page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    let id = page["files"][0]["fileId"]
        .as_str()
        .expect("orphan remains visible");
    assert!(error.to_string().contains("cleanup failed"));
    assert!(
        error.to_string().contains(id),
        "timeout must identify orphan {id}: {error}"
    );
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[tokio::test(start_paused = true)]
async fn fresh_known_single_pass_cancel_timeout_reports_orphan_id() {
    assert_cancel_timeout_reports_orphan(false).await;
}

#[tokio::test(start_paused = true)]
async fn fresh_unknown_single_pass_cancel_timeout_reports_orphan_id() {
    assert_cancel_timeout_reports_orphan(true).await;
}

async fn assert_resume_disabled_cleanup_failure_reports_id(unknown: bool) {
    let sim = Simulator::new().with_failures(vec![b2_sdk::transport::ScriptedFailure::new(
        "b2_cancel_large_file",
        1,
        400,
        "bad_request",
        "cancel failed",
    )]);
    let bucket = sim.seed(if unknown {
        "disabled-unknown-failure"
    } else {
        "disabled-known-failure"
    });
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
    let options = UploadOptions::default()
        .with_part_size(5_000_000)
        .with_concurrency(1);
    let error = if unknown {
        client
            .files()
            .upload(
                &bucket,
                "target",
                b2_sdk::UploadStream::new(failing_unknown_stream()),
                options,
            )
            .await
            .unwrap_err()
    } else {
        client
            .files()
            .upload(&bucket, "target", FailingSinglePass, options)
            .await
            .unwrap_err()
    };
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    let response = client
        .post_json(
            "b2_list_unfinished_large_files",
            Bytes::from(serde_json::json!({"bucketId":bucket}).to_string()),
        )
        .await
        .unwrap();
    let page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    let id = page["files"][0]["fileId"]
        .as_str()
        .expect("orphan remains visible");
    assert!(error.to_string().contains("cleanup failed"), "{error}");
    assert!(
        error.to_string().contains(id),
        "error must identify orphan {id}: {error}"
    );
}

async fn assert_resume_disabled_cleanup_timeout_reports_id(unknown: bool) {
    let sim = Simulator::new();
    let bucket = sim.seed(if unknown {
        "disabled-unknown-timeout"
    } else {
        "disabled-known-timeout"
    });
    let transport = Arc::new(StallCancel {
        sim: sim.clone(),
        cancellations: std::sync::atomic::AtomicUsize::new(0),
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
    let options = UploadOptions::default()
        .with_part_size(5_000_000)
        .with_concurrency(1);
    let started = tokio::time::Instant::now();
    let result = if unknown {
        tokio::time::timeout(
            std::time::Duration::from_secs(35),
            client.files().upload(
                &bucket,
                "target",
                b2_sdk::UploadStream::new(failing_unknown_stream()),
                options,
            ),
        )
        .await
    } else {
        tokio::time::timeout(
            std::time::Duration::from_secs(35),
            client
                .files()
                .upload(&bucket, "target", FailingSinglePass, options),
        )
        .await
    };
    let error = result
        .expect("cleanup must complete within its deadline")
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert_eq!(started.elapsed(), std::time::Duration::from_secs(30));
    assert_eq!(
        transport
            .cancellations
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    let response = client
        .post_json(
            "b2_list_unfinished_large_files",
            Bytes::from(serde_json::json!({"bucketId":bucket}).to_string()),
        )
        .await
        .unwrap();
    let page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    let id = page["files"][0]["fileId"]
        .as_str()
        .expect("orphan remains visible");
    assert!(error.to_string().contains("cleanup failed"));
    assert!(
        error.to_string().contains(id),
        "error must identify orphan {id}: {error}"
    );
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[tokio::test(start_paused = true)]
async fn resume_disabled_known_cleanup_timeout_reports_orphan_id() {
    assert_resume_disabled_cleanup_timeout_reports_id(false).await;
}

#[tokio::test(start_paused = true)]
async fn resume_disabled_unknown_cleanup_timeout_reports_orphan_id() {
    assert_resume_disabled_cleanup_timeout_reports_id(true).await;
}

#[tokio::test]
async fn resume_disabled_known_cleanup_failure_reports_orphan_id() {
    assert_resume_disabled_cleanup_failure_reports_id(false).await;
}

#[tokio::test]
async fn resume_disabled_unknown_cleanup_failure_reports_orphan_id() {
    assert_resume_disabled_cleanup_failure_reports_id(true).await;
}

#[tokio::test]
async fn fresh_single_pass_resume_cancel_failure_reports_orphan_id() {
    let sim = Simulator::new().with_failures(vec![b2_sdk::transport::ScriptedFailure::new(
        "b2_cancel_large_file",
        1,
        400,
        "bad_request",
        "cancel failed",
    )]);
    let bucket = sim.seed("resume-fresh-single-pass-cancel-failure");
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
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            FailingSinglePass,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1)
                .with_resume(true),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    let response = client
        .post_json(
            "b2_list_unfinished_large_files",
            Bytes::from(serde_json::json!({"bucketId":bucket}).to_string()),
        )
        .await
        .unwrap();
    let page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    let id = page["files"][0]["fileId"]
        .as_str()
        .expect("orphan remains visible");
    assert!(error.to_string().contains("cleanup failed"));
    assert!(
        error.to_string().contains(id),
        "error must identify orphan {id}: {error}"
    );
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[tokio::test(start_paused = true)]
async fn fresh_single_pass_retry_and_cancel_failure_keeps_orphan_id_on_outer_error() {
    let mut failures = (1..=20)
        .map(|attempt| {
            b2_sdk::transport::ScriptedFailure::new(
                "b2_upload_part",
                attempt,
                503,
                "service_unavailable",
                "part upload failed",
            )
        })
        .collect::<Vec<_>>();
    failures.push(b2_sdk::transport::ScriptedFailure::new(
        "b2_cancel_large_file",
        1,
        400,
        "bad_request",
        "cancel failed",
    ));
    let sim = Simulator::new().with_failures(failures);
    let bucket = sim.seed("resume-retry-cancel-failure");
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
    let body = KnownSinglePass {
        bytes: Bytes::from(vec![7; 5_000_001]),
        opens: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            body,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1)
                .with_resume(true),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::NonReplayableUpload);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    let response = client
        .post_json(
            "b2_list_unfinished_large_files",
            Bytes::from(serde_json::json!({"bucketId":bucket}).to_string()),
        )
        .await
        .unwrap();
    let page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    let id = page["files"][0]["fileId"]
        .as_str()
        .expect("orphan remains visible");
    assert!(
        error.to_string().contains(id),
        "outer error must identify orphan {id}: {error}"
    );
    assert!(std::error::Error::source(&error).is_some());
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[tokio::test]
async fn fresh_unknown_single_pass_resume_drop_cancels() {
    use futures_util::StreamExt;
    let sim = Simulator::new();
    let bucket = sim.seed("resume-unknown-drop");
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
    let started = Arc::new(tokio::sync::Notify::new());
    let stream = futures_util::stream::iter(vec![
        Ok(Bytes::from(vec![7; 5_000_000])),
        Ok(Bytes::from_static(b"x")),
    ])
    .chain(futures_util::stream::once({
        let started = started.clone();
        async move {
            started.notify_one();
            std::future::pending::<Result<Bytes, std::io::Error>>().await
        }
    }));
    let task = tokio::spawn(async move {
        client
            .files()
            .upload(
                &bucket,
                "target",
                b2_sdk::UploadStream::new(stream),
                UploadOptions::default()
                    .with_part_size(5_000_000)
                    .with_concurrency(1)
                    .with_resume(true),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    task.abort();
    let _ = task.await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while sim.calls().get("b2_cancel_large_file") != Some(&1) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("drop should initiate cleanup");
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[test]
fn resume_plan_describes_fresh_nonresumable_cleanup() {
    let plan = include_str!("../docs/exec-plans/active/large-resume/plan.md");
    assert!(plan.contains("fresh non-replayable or unknown-length uploads are cancelled"));
    assert!(plan.contains("fresh_unknown_single_pass_resume_drop_cancels"));
}

#[tokio::test]
async fn fresh_single_pass_resume_drop_cancels() {
    #[derive(Debug)]
    struct Stalled(Arc<tokio::sync::Notify>);
    impl b2_sdk::UploadBody for Stalled {
        fn len(&self) -> Option<u64> {
            Some(5_000_001)
        }
        fn replayable(&self) -> bool {
            false
        }
        fn open(
            &self,
        ) -> b2_sdk::transport::BoxFuture<'_, Result<b2_sdk::transport::RequestBody, std::io::Error>>
        {
            let started = self.0.clone();
            Box::pin(async move {
                Ok(Box::pin(futures_util::stream::once(async move {
                    started.notify_one();
                    std::future::pending::<Result<Bytes, std::io::Error>>().await
                })) as b2_sdk::transport::RequestBody)
            })
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("resume-fresh-single-pass-drop");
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
    let started = Arc::new(tokio::sync::Notify::new());
    let task = tokio::spawn({
        let started = started.clone();
        async move {
            client
                .files()
                .upload(
                    &bucket,
                    "target",
                    Stalled(started),
                    UploadOptions::default()
                        .with_part_size(5_000_000)
                        .with_resume(true),
                )
                .await
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    task.abort();
    let _ = task.await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while sim.calls().get("b2_cancel_large_file") != Some(&1) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("drop should initiate cleanup");
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

fn failing_unknown_stream() -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> {
    futures_util::stream::iter(vec![
        Ok(Bytes::from(vec![7; 5_000_000])),
        Ok(Bytes::from_static(b"x")),
        Err(std::io::Error::other("unknown-length source failed")),
    ])
}

#[tokio::test]
async fn fresh_unknown_single_pass_resume_failure_cancels() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-fresh-unknown-failure");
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
    let body = b2_sdk::UploadStream::new(failing_unknown_stream());
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            body,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1)
                .with_resume(true),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert!(!error.to_string().contains("unfinished file ID"));
    assert!(!error.to_string().contains("cleanup failed"));
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

#[tokio::test]
async fn fresh_unknown_single_pass_resume_cancel_failure_reports_orphan_id() {
    let sim = Simulator::new().with_failures(vec![b2_sdk::transport::ScriptedFailure::new(
        "b2_cancel_large_file",
        1,
        400,
        "bad_request",
        "cancel failed",
    )]);
    let bucket = sim.seed("resume-fresh-unknown-cancel-failure");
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
    let body = b2_sdk::UploadStream::new(failing_unknown_stream());
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            body,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1)
                .with_resume(true),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::StreamIo);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
    let response = client
        .post_json(
            "b2_list_unfinished_large_files",
            Bytes::from(serde_json::json!({"bucketId":bucket}).to_string()),
        )
        .await
        .unwrap();
    let page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    let id = page["files"][0]["fileId"]
        .as_str()
        .expect("orphan remains visible");
    assert!(error.to_string().contains("cleanup failed"));
    assert!(
        error.to_string().contains(id),
        "error must identify orphan {id}: {error}"
    );
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}

async fn assert_new_single_pass_without_service_digest(resume: bool) {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-single-pass-new");
    let transport = Arc::new(NoUnfinished {
        sim: sim.clone(),
        lookups: std::sync::Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let source = KnownSinglePass {
        bytes: Bytes::from(vec![1; 5_000_001]),
        opens: opens.clone(),
    };
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            source,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(resume),
        )
        .await
        .unwrap();
    assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::UploadVerification::Unavailable
    );
    assert_eq!(result.content_sha1, b2_sdk::types::ContentSha1::None);
    assert!(!result.file_info.contains_key("large_file_sha1"));
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[tokio::test]
async fn resume_without_unfinished_keeps_d7_single_pass_behavior() {
    assert_new_single_pass_without_service_digest(true).await;
}

#[tokio::test]
async fn fresh_known_single_pass_without_service_digest_reports_unavailable() {
    assert_new_single_pass_without_service_digest(false).await;
}

async fn seed_unfinished_part(sim: &Simulator, bucket: &b2_sdk::types::BucketId) -> String {
    use b2_sdk::transport::HttpTransport;
    let request = http::Request::builder()
        .method("POST")
        .uri("/b2api/v4/b2_start_large_file")
        .header("authorization", "simulator-token")
        .body(Bytes::from(
            serde_json::json!({"bucketId":bucket,"fileName":"target","contentType":"b2/x-auto"})
                .to_string(),
        ))
        .unwrap();
    let response = sim.execute(request).await.unwrap();
    assert!(response.status().is_success());
    let id = serde_json::from_slice::<serde_json::Value>(response.body()).unwrap()["fileId"]
        .as_str()
        .unwrap()
        .to_owned();
    let request = http::Request::builder()
        .method("POST")
        .uri(format!("/upload/part/{id}"))
        .header("authorization", "simulator-part-token")
        .header("x-bz-part-number", "1")
        .header("content-length", "5000000")
        .header(
            "x-bz-content-sha1",
            "3156039fd71e182ec1edcddda5c0071339cc4d5e",
        )
        .body(Bytes::from(vec![1; 5_000_000]))
        .unwrap();
    assert!(sim.execute(request).await.unwrap().status().is_success());
    id
}

#[derive(Debug)]
struct NullEncryptionListing(Simulator);

impl b2_sdk::transport::HttpTransport for NullEncryptionListing {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        let is_listing = request
            .uri()
            .path()
            .ends_with("b2_list_unfinished_large_files");
        Box::pin(async move {
            let mut response = self.0.execute(request).await?;
            if is_listing && response.status().is_success() {
                let mut page: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
                for file in page["files"].as_array_mut().unwrap() {
                    file["serverSideEncryption"]["mode"] = serde_json::Value::Null;
                }
                *response.body_mut() = Bytes::from(page.to_string());
            }
            Ok(response)
        })
    }

    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        self.0.execute_upload(request)
    }
}

#[tokio::test]
async fn resume_reuses_uploaded_part_with_null_encryption_mode() {
    use b2_sdk::transport::HttpTransport;

    let sim = Simulator::new();
    let bucket = sim.seed("resume-null-encryption");
    let id = seed_unfinished_part(&sim, &bucket).await;
    let request = http::Request::builder()
        .method("POST")
        .uri("/b2api/v4/b2_list_unfinished_large_files")
        .header("authorization", "simulator-token")
        .body(Bytes::from(
            serde_json::json!({"bucketId":bucket,"namePrefix":"target"}).to_string(),
        ))
        .unwrap();
    let response = NullEncryptionListing(sim.clone())
        .execute(request)
        .await
        .unwrap();
    assert!(response.status().is_success());
    let listing: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(listing["files"][0]["fileId"], id);
    assert_eq!(
        listing["files"][0]["serverSideEncryption"],
        serde_json::json!({"mode":null,"algorithm":null})
    );

    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(NullEncryptionListing(sim.clone())))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let mut source = vec![1; 5_000_000];
    source.push(3);
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(source),
            UploadOptions::default()
                .with_content_type("b2/x-auto")
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await
        .unwrap();
    assert_eq!(result.file_id.as_str(), id);
    assert_eq!(result.content_length, 5_000_001);
    let calls = sim.calls();
    assert_eq!(calls.get("b2_get_file_info"), None);
    assert_eq!(calls.get("b2_start_large_file"), Some(&1));
    assert_eq!(calls.get("b2_list_parts"), Some(&1));
    assert_eq!(calls.get("b2_upload_part"), Some(&2)); // Seeded part and missing part.
    assert_eq!(calls.get("b2_finish_large_file"), Some(&1));
}

fn existing_fixture(sim: Simulator, file_id: String) -> ResumeExisting {
    ResumeExisting {
        sim,
        file_id,
        encryption_mode: "none".into(),
        content_type: "b2/x-auto".into(),
        file_info: serde_json::json!({}),
        legal_hold: serde_json::Value::Null,
        secure_parts: std::sync::atomic::AtomicUsize::new(0),
        finish_bodies: std::sync::Mutex::new(Vec::new()),
    }
}
#[tokio::test]
async fn resume_error_preserves_existing_parts() {
    let sim = Simulator::new().with_failures(vec![b2_sdk::transport::ScriptedFailure::new(
        "b2_upload_part",
        2,
        400,
        "bad_request",
        "test failure",
    )]);
    let bucket = sim.seed("resume-existing-error");
    let id = seed_unfinished_part(&sim, &bucket).await;
    let transport = Arc::new(existing_fixture(sim.clone(), id));
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let mut source = vec![1; 5_000_000];
    source.push(3);
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(source),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await;
    assert!(result.is_err());
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
}
#[derive(Debug)]
struct StalledExistingResume {
    inner: ResumeExisting,
    started: tokio::sync::Notify,
    cancelled: tokio::sync::Notify,
}
impl b2_sdk::transport::HttpTransport for StalledExistingResume {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        if request.uri().path().ends_with("b2_cancel_large_file") {
            self.cancelled.notify_one();
        }
        b2_sdk::transport::HttpTransport::execute(&self.inner, request)
    }
    fn execute_upload(
        &self,
        _request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        self.started.notify_one();
        Box::pin(std::future::pending())
    }
}
#[tokio::test]
async fn resume_drop_preserves_existing_parts() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-existing-drop");
    let id = seed_unfinished_part(&sim, &bucket).await;
    let transport = Arc::new(StalledExistingResume {
        inner: existing_fixture(sim.clone(), id),
        started: tokio::sync::Notify::new(),
        cancelled: tokio::sync::Notify::new(),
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
    let mut source = vec![1; 5_000_000];
    source.push(3);
    let task = tokio::spawn(async move {
        client
            .files()
            .upload(
                &bucket,
                "target",
                Bytes::from(source),
                UploadOptions::default()
                    .with_part_size(5_000_000)
                    .with_resume(true),
            )
            .await
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        transport.started.notified(),
    )
    .await
    .expect("missing part did not start");
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(100),
            transport.cancelled.notified()
        )
        .await
        .is_err()
    );
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[tokio::test]
async fn resume_rejects_custom_file_info_mismatch() {
    assert_lock_resume_rejected(
        serde_json::Value::Null,
        serde_json::Value::Null,
        UploadOptions::default().with_file_info("color", "blue"),
    )
    .await;
}

#[tokio::test]
async fn resume_off_starts_new_large_file() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-off");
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
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default().with_part_size(5_000_000),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
    let calls = sim.calls();
    assert_eq!(calls.get("b2_start_large_file"), Some(&1));
    assert_eq!(calls.get("b2_list_unfinished_large_files"), None);
    assert_eq!(calls.get("b2_list_parts"), None);
}
#[tokio::test]
async fn sse_c_large_start_records_key_id() {
    let sim = Simulator::new();
    let bucket = sim.seed("ssec-large-info");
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
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_customer_key(resume_key())
                .with_file_info("SSE_C_KEY_ID", "key-label"),
        )
        .await
        .unwrap();
    assert_eq!(
        result.file_info.get("sse_c_key_id").map(String::as_str),
        Some("key-label")
    );
    assert!(!result.file_info.contains_key("SSE_C_KEY_ID"));
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
}

#[tokio::test]
async fn resume_sse_c_requires_key_id() {
    let key = b2_sdk::encryption::SseCustomerKey::new([7; 32]);
    assert_sse_resume_rejected(Some(key), Some("key-label"), None).await;
}

#[tokio::test]
async fn resume_rejects_explicit_content_type_mismatch() {
    assert_lock_resume_rejected(
        serde_json::Value::Null,
        serde_json::Value::Null,
        UploadOptions::default().with_content_type("image/png"),
    )
    .await;
}

#[tokio::test]
async fn resume_preserves_full_file_info_without_stored_checksum() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-full-info");
    let id = seed_unfinished_part(&sim, &bucket).await;
    let mut transport = existing_fixture(sim.clone(), id);
    let mut info = serde_json::Map::new();
    let mut options = UploadOptions::default()
        .with_part_size(5_000_000)
        .with_resume(true);
    for n in 0..10 {
        let name = format!("field-{n}");
        info.insert(name.clone(), serde_json::json!("value"));
        options = options.with_file_info(name, "value");
    }
    transport.file_info = serde_json::Value::Object(info);
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(transport))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let mut source = vec![1; 5_000_000];
    source.push(3);
    let result = client
        .files()
        .upload(&bucket, "target", Bytes::from(source), options)
        .await
        .unwrap();
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::UploadVerification::Unavailable
    );
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[tokio::test]
async fn resume_omitted_locks_preserved() {
    assert_resume_existing("none", "b2/x-auto", None, None, false, false).await;
}
#[tokio::test]
async fn resume_rejects_encryption_mode_mismatch() {
    assert_lock_resume_rejected(
        serde_json::Value::Null,
        serde_json::Value::Null,
        UploadOptions::default().with_customer_key(resume_key()),
    )
    .await;
}

#[test]
fn key_id_rejects_unpadded_base64_key_and_md5() {
    use b2_sdk::encryption::{KeyId, SseCustomerKey};
    for id in [
        "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc",
        "y4HAEFCYWuvAXWFTtA1Qpg",
    ] {
        assert!(
            SseCustomerKey::new([7; 32])
                .with_key_id(KeyId::new(id).unwrap())
                .is_err()
        );
    }
}

#[derive(Debug)]
struct CountedReplayable {
    bytes: Bytes,
    opens: Arc<std::sync::atomic::AtomicUsize>,
}
impl b2_sdk::UploadBody for CountedReplayable {
    fn len(&self) -> Option<u64> {
        Some(self.bytes.len() as u64)
    }
    fn replayable(&self) -> bool {
        true
    }
    fn open(
        &self,
    ) -> b2_sdk::transport::BoxFuture<'_, Result<b2_sdk::transport::RequestBody, std::io::Error>>
    {
        self.opens.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let bytes = self.bytes.clone();
        Box::pin(async move {
            Ok(
                Box::pin(futures_util::stream::once(async move { Ok(bytes) }))
                    as b2_sdk::transport::RequestBody,
            )
        })
    }
}
#[tokio::test]
async fn resume_reads_replayable_source_twice() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-two-passes");
    let id = seed_unfinished_part(&sim, &bucket).await;
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(existing_fixture(sim.clone(), id)))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let mut bytes = vec![1; 5_000_000];
    bytes.push(3);
    let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let body = CountedReplayable {
        bytes: Bytes::from(bytes),
        opens: opens.clone(),
    };
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            body,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await
        .unwrap();
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::UploadVerification::Unavailable
    );
    assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[test]
fn key_id_rejects_url_safe_base64_key() {
    let id = b2_sdk::encryption::KeyId::new("__________________________________________8").unwrap();
    assert!(
        b2_sdk::encryption::SseCustomerKey::new([255; 32])
            .with_key_id(id)
            .is_err()
    );
}

#[tokio::test]
async fn resume_matches_file_info_keys_case_insensitively() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-info-case");
    let id = seed_unfinished_part(&sim, &bucket).await;
    let mut transport = existing_fixture(sim.clone(), id);
    transport.file_info = serde_json::json!({"author":"alice"});
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(transport))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let mut source = vec![1; 5_000_000];
    source.push(3);
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(source),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true)
                .with_file_info("Author", "alice"),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&1));
}

#[tokio::test]
async fn resume_rejects_ambiguous_case_duplicate_info_names() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-info-duplicate");
    let id = seed_unfinished_part(&sim, &bucket).await;
    let mut transport = existing_fixture(sim.clone(), id);
    transport.file_info = serde_json::json!({"Author":"bob","author":"alice"});
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(transport))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let mut source = vec![1; 5_000_000];
    source.push(3);
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(source),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true)
                .with_file_info("author", "alice"),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[tokio::test]
async fn resume_accepts_mixed_case_stored_sse_key_id() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-mixed-sse-id");
    let id = seed_unfinished_part(&sim, &bucket).await;
    let mut transport = existing_fixture(sim.clone(), id);
    transport.encryption_mode = "SSE-C".into();
    transport.file_info = serde_json::json!({"SSE_C_KEY_ID":"key-label","author":"alice"});
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(transport))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let mut source = vec![1; 5_000_000];
    source.push(3);
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(source),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true)
                .with_file_info("author", "alice")
                .with_customer_key(resume_key()),
        )
        .await
        .unwrap();
    assert_eq!(result.content_length, 5_000_001);
}

#[test]
fn upload_metadata_docs_explain_sse_c_id_limits() {
    let source = include_str!("../src/files/upload.rs");
    let doc = source
        .split("/// Add one custom file-information entry.")
        .nth(1)
        .unwrap()
        .split("pub fn with_file_info")
        .next()
        .unwrap();
    assert!(doc.contains("SSE-C key ID occupies one"));
    assert!(doc.contains("2,048-byte secure-header limit"));
}

#[tokio::test]
async fn resume_single_pass_checksum_mismatch_cancels_fresh_upload() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-checksum-mismatch");
    let transport = Arc::new(NoUnfinished {
        sim: sim.clone(),
        lookups: std::sync::Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let stream = b2_sdk::UploadStream::new(futures_util::stream::once(async {
        Ok(Bytes::from(vec![1; 5_000_001]))
    }));
    let wrong =
        b2_sdk::types::Sha1Digest::from_hex("0000000000000000000000000000000000000000").unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            stream,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true)
                .with_whole_file_sha1(wrong),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert_eq!(sim.calls().get("b2_start_large_file"), Some(&1));
    assert_eq!(sim.calls().get("b2_finish_large_file"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), Some(&1));
}

#[tokio::test]
async fn plaintext_upload_preserves_caller_sse_c_key_id_metadata() {
    let sim = Simulator::new();
    let bucket = sim.seed("plaintext-custom-sse-id");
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
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from_static(b"abc"),
            UploadOptions::default().with_file_info("sse_c_key_id", "caller-label"),
        )
        .await
        .unwrap();
    assert_eq!(
        result.file_info.get("sse_c_key_id").map(String::as_str),
        Some("caller-label")
    );
}
#[tokio::test]
async fn sse_c_key_without_id_rejects_caller_sse_c_key_id_metadata() {
    let sim = Simulator::new();
    let bucket = sim.seed("ssec-no-key-id");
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
    let before = sim.calls();
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from_static(b"abc"),
            UploadOptions::default()
                .with_customer_key(b2_sdk::encryption::SseCustomerKey::new([7; 32]))
                .with_file_info("sse_c_key_id", "caller-label"),
        )
        .await;
    assert!(matches!(result, Err(ref e) if e.kind() == b2_sdk::ErrorKind::InvalidConfig));
    assert_eq!(sim.calls(), before);
}

#[tokio::test]
async fn resume_checks_plain_sse_c_key_id_metadata_as_custom_info() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-plain-id-info");
    let id = seed_unfinished_part(&sim, &bucket).await;
    let mut transport = existing_fixture(sim.clone(), id);
    transport.file_info = serde_json::json!({"sse_c_key_id":"original"});
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(transport))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let mut source = vec![1; 5_000_000];
    source.push(3);
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(source),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true)
                .with_file_info("sse_c_key_id", "different"),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(error.to_string().contains("file info"));
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[test]
fn key_id_rejects_raw_ascii_key_material() {
    let raw = "A".repeat(32);
    for id in [raw.clone(), format!("label-{raw}")] {
        let id = b2_sdk::encryption::KeyId::new(id).unwrap();
        assert!(
            b2_sdk::encryption::SseCustomerKey::new([b'A'; 32])
                .with_key_id(id)
                .is_err()
        );
    }
}

#[test]
fn key_id_rejects_embedded_key_encodings() {
    let id = b2_sdk::encryption::KeyId::new("label-BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=")
        .unwrap();
    assert!(
        b2_sdk::encryption::SseCustomerKey::new([7; 32])
            .with_key_id(id)
            .is_err()
    );
}

#[tokio::test]
async fn resume_sse_b2_mismatched_encryption_rejected() {
    assert_lock_resume_rejected(
        serde_json::Value::Null,
        serde_json::Value::Null,
        UploadOptions::default().with_sse_b2(),
    )
    .await;
}
#[tokio::test]
async fn resume_sse_b2_rejects_unencrypted_existing_upload() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-sseb2-unverified");
    let transport = Arc::new(UnfinishedListing {
        sim: sim.clone(),
        pages: std::sync::Mutex::new(std::collections::VecDeque::from([
            serde_json::json!({"files":[{"fileName":"target","fileId":"existing-id","serverSideEncryption":{"mode":"none","algorithm":null}}],"nextFileId":null}),
        ])),
        requests: std::sync::Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true)
                .with_sse_b2(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(error.to_string().contains("encryption does not match"));
    assert_eq!(sim.calls().get("b2_upload_part"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[tokio::test]
async fn resume_sse_b2_unverifiable_encryption_rejected() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-sseb2-unverified");
    let transport = Arc::new(UnfinishedListing {
        sim: sim.clone(),
        pages: std::sync::Mutex::new(std::collections::VecDeque::from([
            serde_json::json!({"files":[{"fileName":"target","fileId":"existing-id","unused":"not-encryption"}],"nextFileId":null}),
        ])),
        requests: std::sync::Mutex::new(Vec::new()),
    });
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true)
                .with_sse_b2(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    assert!(error.to_string().contains("encryption cannot be verified"));
    assert_eq!(sim.calls().get("b2_list_parts"), None);
    assert_eq!(sim.calls().get("b2_get_file_info"), None);
    assert_eq!(sim.calls().get("b2_upload_part"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[tokio::test]
async fn resume_credits_completed_parts_in_progress() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-progress");
    let id = seed_unfinished_part(&sim, &bucket).await;
    let transport = Arc::new(existing_fixture(sim.clone(), id));
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let output = calls.clone();
    let mut source = vec![1; 5_000_000];
    source.extend(vec![2; 5_000_000]);
    source.push(3);
    client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(source),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_concurrency(1)
                .with_resume(true)
                .with_progress(move |done, total| output.lock().unwrap().push((done, total))),
        )
        .await
        .unwrap();
    let values = calls.lock().unwrap();
    assert!(
        values
            .first()
            .is_some_and(|(done, total)| *done >= 5_000_000 && *total == Some(10_000_001))
    );
    assert_eq!(values.last(), Some(&(10_000_001, Some(10_000_001))));
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&3)); // one seed and two missing parts
}

#[derive(Debug)]
struct ResumePages {
    sim: Simulator,
    endpoint: &'static str,
    pages: std::sync::Mutex<std::collections::VecDeque<(u16, serde_json::Value)>>,
    requests: std::sync::Mutex<Vec<serde_json::Value>>,
}

impl b2_sdk::transport::HttpTransport for ResumePages {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        let path = request.uri().path();
        if path.ends_with(self.endpoint) {
            self.requests
                .lock()
                .unwrap()
                .push(serde_json::from_slice(request.body()).unwrap());
            let (status, body) = self
                .pages
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected page request");
            return Box::pin(async move {
                Ok(http::Response::builder()
                    .status(status)
                    .body(Bytes::from(body.to_string()))
                    .unwrap())
            });
        }
        if path.ends_with("b2_list_unfinished_large_files") {
            let body = serde_json::json!({"files":[{
                "fileName":"target","fileId":"unfinished-id","serverSideEncryption":{"mode":"none","algorithm":null},
                "fileInfo":{}, "contentType":"b2/x-auto"
            }]});
            return Box::pin(async move { Ok(http::Response::new(Bytes::from(body.to_string()))) });
        }
        self.sim.execute(request)
    }
}

#[tokio::test]
async fn resume_rejects_invalid_pages_before_mutating_an_upload() {
    use b2_sdk::ErrorKind;
    use serde_json::json;

    let part = json!({"partNumber":1,"contentLength":5000000,"contentSha1":"3156039fd71e182ec1edcddda5c0071339cc4d5e"});
    let first = json!({"files":[],"nextFileId":"candidate"});
    let provider_error = json!({"code":"access_denied","message":"listing denied"});
    for (endpoint, pages, kind, reason) in [
        (
            "b2_list_parts",
            vec![(200, json!({"parts":0}))],
            ErrorKind::Serialization,
            "part listing missing parts",
        ),
        (
            "b2_list_parts",
            vec![(200, json!({"parts":[{"partNumber":1}]}))],
            ErrorKind::Serialization,
            "part length missing",
        ),
        (
            "b2_list_parts",
            vec![(
                200,
                json!({"parts":[{"partNumber":1,"contentLength":5000000}]}),
            )],
            ErrorKind::Serialization,
            "part checksum missing",
        ),
        (
            "b2_list_unfinished_large_files",
            vec![(200, json!({"files":0}))],
            ErrorKind::Serialization,
            "unfinished upload listing missing files",
        ),
        (
            "b2_list_unfinished_large_files",
            vec![(
                200,
                json!({"files":[{"fileName":"target"}],"nextFileId":""}),
            )],
            ErrorKind::Serialization,
            "unfinished upload missing file ID",
        ),
        (
            "b2_list_unfinished_large_files",
            vec![(200, json!({"files":[{"fileName":"target"}]}))],
            ErrorKind::Serialization,
            "unfinished upload missing file ID",
        ),
        (
            "b2_list_unfinished_large_files",
            vec![(
                200,
                json!({"files":[{"fileName":"target"},{"fileName":"target","fileId":"candidate"}]}),
            )],
            ErrorKind::Serialization,
            "unfinished upload missing file ID",
        ),
        (
            "b2_list_parts",
            vec![
                (200, json!({"parts":[], "nextPartNumber":3})),
                (200, json!({"parts":[{"partNumber":3}]})),
            ],
            ErrorKind::InvalidConfig,
            "unfinished upload has a part beyond the source layout",
        ),
        (
            "b2_list_parts",
            vec![(
                200,
                json!({"parts":[{
                    "partNumber":2,"contentLength":1,"contentSha1":"0000000000000000000000000000000000000000"
                }]}),
            )],
            ErrorKind::ChecksumMismatch,
            "unfinished upload part does not match source",
        ),
        (
            "b2_list_parts",
            vec![(200, json!({"parts":[part,part]}))],
            ErrorKind::Serialization,
            "duplicate part number",
        ),
        (
            "b2_list_parts",
            vec![(200, json!({"parts":[],"nextPartNumber":1}))],
            ErrorKind::Serialization,
            "invalid part listing cursor",
        ),
        (
            "b2_list_parts",
            vec![(200, json!({"parts":[{"contentLength":5}]}))],
            ErrorKind::Serialization,
            "part number missing",
        ),
        (
            "b2_list_parts",
            vec![(403, provider_error.clone())],
            ErrorKind::Api,
            "access_denied",
        ),
        (
            "b2_list_unfinished_large_files",
            vec![(200, json!({"files":[],"nextFileId":true}))],
            ErrorKind::Serialization,
            "invalid unfinished upload cursor",
        ),
        (
            "b2_list_unfinished_large_files",
            vec![(200, first.clone()), (200, first)],
            ErrorKind::Serialization,
            "unfinished upload cursor repeated",
        ),
        (
            "b2_list_unfinished_large_files",
            vec![(403, provider_error)],
            ErrorKind::Api,
            "access_denied",
        ),
    ] {
        let sim = Simulator::new();
        let bucket = sim.seed("malformed-resume-page");
        let count = pages.len();
        let transport = Arc::new(ResumePages {
            sim: sim.clone(),
            endpoint,
            pages: std::sync::Mutex::new(pages.into()),
            requests: Default::default(),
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
        let error = client
            .files()
            .upload(
                &bucket,
                "target",
                Bytes::from(vec![0; 5_000_001]),
                UploadOptions::default()
                    .with_part_size(5_000_000)
                    .with_resume(true),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert!(error.to_string().contains(reason), "{error}");
        let requests = transport.requests.lock().unwrap();
        assert_eq!(requests.len(), count);
        if count == 2 {
            if endpoint == "b2_list_parts" {
                assert_eq!(requests[1]["startPartNumber"], 3);
            } else {
                assert_eq!(requests[1]["startFileId"], "candidate");
            }
        }
        for write in [
            "b2_upload_part",
            "b2_start_large_file",
            "b2_finish_large_file",
            "b2_cancel_large_file",
        ] {
            assert_eq!(sim.calls().get(write), None, "{write}");
        }
    }
}

#[tokio::test]
async fn resume_checks_the_final_part_when_source_chunks_cross_part_boundaries() {
    struct SplitSource;
    impl b2_sdk::UploadBody for SplitSource {
        fn len(&self) -> Option<u64> {
            Some(5_000_002)
        }
        fn replayable(&self) -> bool {
            true
        }
        fn open(
            &self,
        ) -> b2_sdk::transport::BoxFuture<'_, Result<b2_sdk::transport::RequestBody, std::io::Error>>
        {
            Box::pin(async {
                let stream: b2_sdk::transport::RequestBody =
                    Box::pin(futures_util::stream::iter([
                        Ok(Bytes::from_static(b"a")),
                        Ok(Bytes::from(vec![b'a'; 5_000_000])),
                        Ok(Bytes::from_static(b"a")),
                    ]));
                Ok(stream)
            })
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("resume-split-source");
    let transport = ResumePages {
        sim: sim.clone(),
        endpoint: "b2_list_parts",
        pages: std::sync::Mutex::new([(200, serde_json::json!({"parts":[{
            "partNumber":2, "contentLength":2, "contentSha1":"0000000000000000000000000000000000000000"
        }]}))].into()),
        requests: Default::default(),
    };
    let client = Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(transport))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            SplitSource,
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert!(
        error
            .to_string()
            .contains("unfinished upload part does not match source")
    );
    assert_eq!(sim.calls().get("b2_get_upload_part_url"), None);
}

#[tokio::test]
async fn resume_rejects_short_long_or_inconsistent_sources_before_uploading() {
    use b2_sdk::transport::{BoxFuture, RequestBody};
    use b2_sdk::{ErrorKind, UploadBody};

    struct DeclaredSource(Bytes);
    impl UploadBody for DeclaredSource {
        fn len(&self) -> Option<u64> {
            Some(5_000_001)
        }
        fn replayable(&self) -> bool {
            true
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            let bytes = self.0.clone();
            Box::pin(async move {
                let stream: RequestBody = Box::pin(futures_util::stream::iter([Ok(bytes)]));
                Ok(stream)
            })
        }
    }

    for (size, kind, reason) in [
        (
            5_000_000,
            ErrorKind::StreamIo,
            "upload body shorter than declared length",
        ),
        (
            5_000_002,
            ErrorKind::StreamIo,
            "upload body exceeds declared length",
        ),
        (
            5_000_001,
            ErrorKind::ChecksumMismatch,
            "upload source checksum did not match",
        ),
    ] {
        let sim = Simulator::new();
        let bucket = sim.seed("resume-invalid-source");
        let transport = Arc::new(ResumePages {
            sim: sim.clone(),
            endpoint: "b2_list_parts",
            pages: std::sync::Mutex::new(
                [(200, serde_json::json!({"parts":[],"nextPartNumber":0}))].into(),
            ),
            requests: Default::default(),
        });
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new()
                .with_transport(transport.clone())
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        let expected =
            b2_sdk::types::Sha1Digest::from_hex("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
                .unwrap();
        let error = client
            .files()
            .upload(
                &bucket,
                "target",
                DeclaredSource(Bytes::from(vec![1; size])),
                UploadOptions::default()
                    .with_resume(true)
                    .with_part_size(5_000_000)
                    .with_whole_file_sha1(expected),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), kind);
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(transport.requests.lock().unwrap().len(), 1);
        assert_eq!(sim.calls().get("b2_get_upload_part_url"), None);
        assert_eq!(sim.calls().get("b2_start_large_file"), None);
        assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
    }
}

#[tokio::test]
async fn resume_rejects_unavailable_lock_and_malformed_encryption_metadata() {
    use b2_sdk::ErrorKind;
    use b2_sdk::encryption::{KeyId, SseCustomerKey};
    use b2_sdk::files::retention::FileRetention;
    use b2_sdk::types::{LegalHold, RetentionMode};
    use serde_json::json;

    let base = UploadOptions::default()
        .with_resume(true)
        .with_part_size(5_000_000);
    let key = SseCustomerKey::new([3; 32])
        .with_key_id(KeyId::new("resume-key").unwrap())
        .unwrap();
    for (field, value, options, kind, reason) in [
        (
            "absent",
            json!(null),
            base.clone().with_legal_hold(LegalHold::On),
            ErrorKind::InvalidConfig,
            "unfinished legal hold is unavailable",
        ),
        (
            "absent",
            json!(null),
            base.clone().with_retention(FileRetention::new(
                RetentionMode::Governance,
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(4_102_444_800),
            )),
            ErrorKind::InvalidConfig,
            "unfinished retention is unavailable",
        ),
        (
            "serverSideEncryption",
            json!({"mode":"SSE-B2","algorithm":"invalid"}),
            base.clone().with_sse_b2(),
            ErrorKind::InvalidConfig,
            "unfinished upload encryption does not match",
        ),
        (
            "serverSideEncryption",
            json!({"mode":"SSE-unknown","algorithm":"AES256"}),
            base.clone().with_sse_b2(),
            ErrorKind::InvalidConfig,
            "unfinished upload encryption does not match",
        ),
        (
            "serverSideEncryption",
            json!({"mode":"SSE-B2","algorithm":"invalid"}),
            base.clone(),
            ErrorKind::InvalidConfig,
            "unfinished upload encryption cannot be verified",
        ),
        (
            "serverSideEncryption",
            json!({"algorithm":null}),
            base.clone(),
            ErrorKind::InvalidConfig,
            "unfinished upload encryption cannot be verified",
        ),
        (
            "serverSideEncryption",
            json!({"mode":"SSE-C","algorithm":"invalid"}),
            base.clone().with_customer_key(key.clone()),
            ErrorKind::InvalidConfig,
            "unfinished upload encryption does not match",
        ),
        (
            "serverSideEncryption",
            json!({"mode":"SSE-B2","algorithm":"AES256"}),
            base.clone().with_customer_key(key.clone()),
            ErrorKind::InvalidConfig,
            "unfinished upload encryption does not match",
        ),
        (
            "serverSideEncryption",
            json!({"mode":"SSE-C","algorithm":"AES256","customerKeyMd5":7}),
            base.clone().with_customer_key(key),
            ErrorKind::Serialization,
            "invalid unfinished encryption metadata",
        ),
        (
            "contentType",
            json!("application/octet-stream"),
            base.clone().with_content_type("text/plain"),
            ErrorKind::InvalidConfig,
            "unfinished upload content type does not match",
        ),
        (
            "fileInfo",
            json!(null),
            base.clone(),
            ErrorKind::Serialization,
            "unfinished upload file info missing",
        ),
        (
            "fileInfo",
            json!({"type":7}),
            base.clone(),
            ErrorKind::Serialization,
            "invalid unfinished file info",
        ),
    ] {
        let sim = Simulator::new();
        let bucket = sim.seed("resume-malformed-metadata");
        let mut file = json!({
            "fileName":"target", "fileId":"existing-id", "fileInfo":{}, "serverSideEncryption":{"mode":null}
        });
        file[field] = value;
        let transport = Arc::new(ResumePages {
            sim: sim.clone(),
            endpoint: "b2_list_unfinished_large_files",
            pages: std::sync::Mutex::new([(200, json!({"files":[file]}))].into()),
            requests: Default::default(),
        });
        let client = Client::new(
            "id",
            "secret",
            ClientOptions::new()
                .with_transport(transport.clone())
                .with_api_base("http://b2sim.invalid")
                .with_danger_accept_any_host(),
        )
        .await
        .unwrap();
        let error = client
            .files()
            .upload(&bucket, "target", Bytes::from(vec![1; 5_000_001]), options)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(transport.requests.lock().unwrap().len(), 1);
        for forbidden in [
            "b2_list_parts",
            "b2_start_large_file",
            "b2_get_upload_part_url",
            "b2_cancel_large_file",
        ] {
            assert_eq!(sim.calls().get(forbidden), None);
        }
    }
}

#[tokio::test]
async fn resume_rechecks_the_reopened_source_before_reusing_a_part() {
    use b2_sdk::UploadBody;
    use b2_sdk::transport::{BoxFuture, RequestBody};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ChangedSource(Arc<AtomicUsize>);
    impl UploadBody for ChangedSource {
        fn len(&self) -> Option<u64> {
            Some(5_000_001)
        }
        fn replayable(&self) -> bool {
            true
        }
        fn open(&self) -> BoxFuture<'_, Result<RequestBody, std::io::Error>> {
            let n = self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let stream: RequestBody =
                    Box::pin(futures_util::stream::iter([Ok(Bytes::from(vec![
                        if n == 0 {
                            1
                        } else {
                            2
                        };
                        5_000_001
                    ]))]));
                Ok(stream)
            })
        }
    }
    let sim = Simulator::new();
    let bucket = sim.seed("resume-changed-during-replay");
    let transport = Arc::new(ResumePages {
        sim: sim.clone(), endpoint:"b2_list_parts",
        pages: std::sync::Mutex::new([(200,serde_json::json!({"parts":[{
            "partNumber":1,"contentLength":5000000,"contentSha1":"3156039fd71e182ec1edcddda5c0071339cc4d5e"
        }]}))].into()),
        requests: Default::default(),
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(transport)
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    let opened = Arc::new(AtomicUsize::new(0));
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            ChangedSource(opened.clone()),
            UploadOptions::default()
                .with_resume(true)
                .with_part_size(5_000_000),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert!(
        error
            .to_string()
            .contains("upload source changed during resume"),
        "{error}"
    );
    assert_eq!(opened.load(Ordering::SeqCst), 2);
    assert_eq!(sim.calls().get("b2_upload_part"), None);
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[derive(Clone, Copy, Debug)]
enum MultipartReply {
    MalformedFinish,
    InvalidFinishMetadata(&'static str, &'static str),
    ServiceDigest(&'static str),
    ReconciledServiceDigest,
    WrongLength,
    WrongPartFile,
    MissingPartFile,
}

#[derive(Debug)]
struct MultipartReplies {
    sim: Simulator,
    reply: MultipartReply,
}

impl b2_sdk::transport::HttpTransport for MultipartReplies {
    fn execute(
        &self,
        request: http::Request<Bytes>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        let is_finish = request.uri().path().ends_with("/b2_finish_large_file");
        let is_lookup = request.uri().path().ends_with("/b2_get_file_info");
        let is_part_url = request.uri().path().ends_with("/b2_get_upload_part_url");
        Box::pin(async move {
            let mut response = self.sim.execute(request).await?;
            if !response.status().is_success() {
                return Ok(response);
            }
            let change = match self.reply {
                MultipartReply::MalformedFinish if is_finish => {
                    ("uploadTimestamp", "not a timestamp".into())
                }
                MultipartReply::InvalidFinishMetadata(field, value) if is_finish => {
                    (field, value.into())
                }
                MultipartReply::ServiceDigest(digest) if is_finish => {
                    ("contentSha1", digest.into())
                }
                MultipartReply::ReconciledServiceDigest if is_finish => {
                    return Err(b2_sdk::transport::TransportError::outcome_unknown(
                        "response lost after finish",
                    ));
                }
                MultipartReply::ReconciledServiceDigest if is_lookup => (
                    "contentSha1",
                    "226499fa5550aa7c8bdc9bf23d3019cf42d80ed6".into(),
                ),
                MultipartReply::WrongLength if is_finish => ("contentLength", 5_000_000.into()),
                MultipartReply::WrongPartFile if is_part_url => ("fileId", "other-file".into()),
                MultipartReply::MissingPartFile if is_part_url => {
                    ("fileId", serde_json::Value::Null)
                }
                _ => return Ok(response),
            };
            let mut value: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
            if change.1.is_null() {
                value.as_object_mut().unwrap().remove(change.0);
            } else {
                value[change.0] = change.1;
            }
            *response.body_mut() = Bytes::from(value.to_string());
            Ok(response)
        })
    }

    fn execute_upload(
        &self,
        request: http::Request<b2_sdk::transport::RequestBody>,
    ) -> b2_sdk::transport::BoxFuture<
        '_,
        Result<http::Response<Bytes>, b2_sdk::transport::TransportError>,
    > {
        self.sim.execute_upload(request)
    }
}

async fn client_with_multipart_reply(sim: &Simulator, reply: MultipartReply) -> Client {
    Client::new(
        "id",
        "simulator-key",
        ClientOptions::new()
            .with_transport(Arc::new(MultipartReplies {
                sim: sim.clone(),
                reply,
            }))
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn multipart_malformed_finish_reconciles_committed_file_without_cancelling() {
    let sim = Simulator::new();
    let bucket = sim.seed("malformed-finish");
    let client = client_with_multipart_reply(&sim, MultipartReply::MalformedFinish).await;
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default().with_part_size(5_000_000),
        )
        .await;
    let calls = sim.calls();
    assert_eq!(calls.get("b2_cancel_large_file"), None, "{result:?}");
    assert_eq!(calls.get("b2_finish_large_file"), Some(&1));
    assert_eq!(calls.get("b2_get_file_info"), Some(&1));
    let result = result.unwrap();
    assert_eq!(result.action, b2_sdk::types::FileAction::Upload);
    assert_eq!(result.content_length, 5_000_001);
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::UploadVerification::Unavailable
    );
}

#[tokio::test]
async fn multipart_finish_reconciles_invalid_version_metadata() {
    for (field, value) in [
        ("fileId", "other-file"),
        ("action", "hide"),
        ("contentSha1", "hex_digits_at_end"),
    ] {
        let sim = Simulator::new();
        let bucket = sim.seed("finish-wrong-identity");
        let client =
            client_with_multipart_reply(&sim, MultipartReply::InvalidFinishMetadata(field, value))
                .await;
        let result = client
            .files()
            .upload(
                &bucket,
                "target",
                Bytes::from(vec![1; 5_000_001]),
                UploadOptions::default().with_part_size(5_000_000),
            )
            .await
            .unwrap();
        assert_ne!(result.file_id.as_str(), "other-file");
        assert_eq!(result.action, b2_sdk::types::FileAction::Upload);
        assert_eq!(result.content_sha1, b2_sdk::types::ContentSha1::None);
        assert_eq!(
            result.whole_file_verification(),
            b2_sdk::UploadVerification::Unavailable
        );
        assert_eq!(sim.calls().get("b2_get_file_info"), Some(&1));
        assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
    }
}

#[tokio::test]
async fn multipart_malformed_finish_with_inconclusive_lookup_does_not_report_orphan() {
    let sim = Simulator::new().with_failures(vec![b2_sdk::transport::ScriptedFailure::new(
        "b2_get_file_info",
        1,
        404,
        "not_found",
        "file not found",
    )]);
    let bucket = sim.seed("malformed-finish-missing-info");
    let client = client_with_multipart_reply(&sim, MultipartReply::MalformedFinish).await;
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default().with_part_size(5_000_000),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    assert_eq!(error.orphaned_file_id(), None);
    let calls = sim.calls();
    assert_eq!(calls.get("b2_cancel_large_file"), None);
    assert_eq!(calls.get("b2_finish_large_file"), Some(&1));
    assert_eq!(calls.get("b2_get_file_info"), Some(&1));
}

#[tokio::test]
async fn multipart_resume_checks_service_digest_without_start_digest() {
    // SHA-1 of 5,000,001 bytes of 0x01.
    let matching = "226499fa5550aa7c8bdc9bf23d3019cf42d80ed6";
    for (digest, expected) in [
        (matching, Ok(b2_sdk::UploadVerification::Verified)),
        (
            "0000000000000000000000000000000000000000",
            Err(b2_sdk::ErrorKind::ChecksumMismatch),
        ),
        ("none", Ok(b2_sdk::UploadVerification::Unavailable)),
    ] {
        let sim = Simulator::new();
        let bucket = sim.seed("resume-service-digest");
        let id = seed_unfinished_part(&sim, &bucket).await;
        let client = client_with_multipart_reply(&sim, MultipartReply::ServiceDigest(digest)).await;
        let result = client
            .files()
            .upload(
                &bucket,
                "target",
                Bytes::from(vec![1; 5_000_001]),
                UploadOptions::default()
                    .with_part_size(5_000_000)
                    .with_resume(true),
            )
            .await;
        assert_eq!(
            sim.calls().get("b2_finish_large_file"),
            Some(&1),
            "{digest}"
        );
        assert_eq!(sim.calls().get("b2_get_file_info"), None, "{digest}");
        assert_eq!(sim.calls().get("b2_cancel_large_file"), None, "{digest}");
        match expected {
            Ok(verification) => {
                let result = result.unwrap();
                assert_eq!(result.file_id.as_str(), id);
                assert!(!result.file_info.contains_key("large_file_sha1"));
                assert_eq!(result.whole_file_verification(), verification, "{digest}");
            }
            Err(kind) => {
                let error = result.unwrap_err();
                assert_eq!(error.kind(), kind, "{error}");
                assert_eq!(error.orphaned_file_id(), None);
                assert_eq!(
                    error.to_string(),
                    "checksum mismatch: finished file checksum does not match"
                );
            }
        }
    }
}

#[tokio::test]
async fn multipart_known_single_pass_rejects_service_digest_mismatch_without_cancelling() {
    let sim = Simulator::new();
    let bucket = sim.seed("finish-single-pass-wrong-digest");
    let client = client_with_multipart_reply(
        &sim,
        MultipartReply::ServiceDigest("0000000000000000000000000000000000000000"),
    )
    .await;
    let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let error = client
        .files()
        .upload(
            &bucket,
            "target",
            KnownSinglePass {
                bytes: Bytes::from(vec![1; 5_000_001]),
                opens: opens.clone(),
            },
            UploadOptions::default().with_part_size(5_000_000),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
    assert_eq!(
        error.to_string(),
        "checksum mismatch: finished file checksum does not match"
    );
    assert_eq!(error.orphaned_file_id(), None);
    assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 1);
    let calls = sim.calls();
    assert_eq!(calls.get("b2_start_large_file"), Some(&1));
    assert_eq!(calls.get("b2_upload_part"), Some(&2));
    assert_eq!(calls.get("b2_finish_large_file"), Some(&1));
    assert_eq!(calls.get("b2_get_file_info"), None);
    assert_eq!(calls.get("b2_cancel_large_file"), None);
}

#[tokio::test]
async fn multipart_known_and_unknown_single_pass_verify_matching_service_digest() {
    // SHA-1 of 5,000,001 bytes of 0x01.
    let matching = "226499fa5550aa7c8bdc9bf23d3019cf42d80ed6";
    let sim = Simulator::new();
    let bucket = sim.seed("finish-stream-service-digest");
    let client = client_with_multipart_reply(&sim, MultipartReply::ServiceDigest(matching)).await;
    let source = Bytes::from(vec![1; 5_000_001]);
    let options = UploadOptions::default().with_part_size(5_000_000);
    let known = client
        .files()
        .upload(
            &bucket,
            "known",
            KnownSinglePass {
                bytes: source.clone(),
                opens: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            },
            options.clone(),
        )
        .await
        .unwrap();
    assert!(!known.file_info.contains_key("large_file_sha1"));
    let stream = b2_sdk::UploadStream::new(futures_util::stream::iter([
        Ok(source.slice(..5_000_000)),
        Ok(source.slice(5_000_000..)),
    ]));
    let streamed = client
        .files()
        .upload(&bucket, "streamed", stream, options)
        .await
        .unwrap();
    assert_eq!(streamed.content_length, known.content_length);
    assert_eq!(streamed.content_sha1.to_string(), matching);
    assert!(!streamed.file_info.contains_key("large_file_sha1"));
    assert_eq!(
        known.whole_file_verification(),
        b2_sdk::UploadVerification::Verified
    );
    assert_eq!(
        streamed.whole_file_verification(),
        b2_sdk::UploadVerification::Verified
    );
    assert_eq!(sim.calls().get("b2_upload_part"), Some(&4));
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&2));
}

#[test]
fn resume_rustdoc_distinguishes_service_digest_from_start_metadata() {
    let source = include_str!("../src/files/upload.rs");
    let (before_resume, _) = source.split_once("pub fn with_resume(").unwrap();
    let (_, docs) = before_resume
        .rsplit_once("/// Reuse compatible parts of an unfinished large upload")
        .unwrap();
    let docs = docs.replace("///", " ");
    let docs = docs.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(docs.contains("matching whole-file SHA-1 digest from B2 reports"));
    assert!(docs.contains("`UploadVerification::Verified` regardless of start metadata"));
    assert!(docs.contains(
        "Metadata alone leaves whole-file verification `UploadVerification::Unavailable`"
    ));
    assert!(docs.contains(
        "After B2 acknowledges finish, the SDK reconciles unusable response metadata without cancelling the possibly committed upload."
    ));
}

#[tokio::test(start_paused = true)]
async fn multipart_resume_reconciles_service_digest_without_start_digest() {
    let sim = Simulator::new();
    let bucket = sim.seed("resume-reconciled-service-digest");
    let id = seed_unfinished_part(&sim, &bucket).await;
    let client = client_with_multipart_reply(&sim, MultipartReply::ReconciledServiceDigest).await;
    let result = client
        .files()
        .upload(
            &bucket,
            "target",
            Bytes::from(vec![1; 5_000_001]),
            UploadOptions::default()
                .with_part_size(5_000_000)
                .with_resume(true),
        )
        .await
        .unwrap();
    assert_eq!(result.file_id.as_str(), id);
    assert!(!result.file_info.contains_key("large_file_sha1"));
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::UploadVerification::Verified
    );
    assert_eq!(sim.calls().get("b2_finish_large_file"), Some(&2));
    assert_eq!(sim.calls().get("b2_get_file_info"), Some(&1));
    assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
}

#[tokio::test]
async fn multipart_finish_rejects_contradictory_length_without_cancelling() {
    for known_length in [true, false] {
        let sim = Simulator::new();
        let bucket = sim.seed("finish-wrong-length");
        let client = client_with_multipart_reply(&sim, MultipartReply::WrongLength).await;
        let source = Bytes::from(vec![1; 5_000_001]);
        let digest =
            b2_sdk::types::Sha1Digest::from_hex("226499fa5550aa7c8bdc9bf23d3019cf42d80ed6")
                .unwrap();
        let options = UploadOptions::default()
            .with_part_size(5_000_000)
            .with_whole_file_sha1(digest);
        let result = if known_length {
            client
                .files()
                .upload(&bucket, "target", source, options)
                .await
        } else {
            let body = b2_sdk::UploadStream::new(futures_util::stream::iter([Ok(source)]));
            client
                .files()
                .upload(&bucket, "target", body, options)
                .await
        };
        let error = result.unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::ChecksumMismatch);
        assert_eq!(error.orphaned_file_id(), None);
        assert_eq!(sim.calls().get("b2_cancel_large_file"), None);
    }
}

#[tokio::test]
async fn multipart_part_endpoint_requires_matching_file_before_post() {
    for reply in [
        MultipartReply::WrongPartFile,
        MultipartReply::MissingPartFile,
    ] {
        let sim = Simulator::new();
        let bucket = sim.seed("wrong-part-endpoint");
        let client = client_with_multipart_reply(&sim, reply).await;
        let error = client
            .files()
            .upload(
                &bucket,
                "target",
                Bytes::from(vec![1; 5_000_001]),
                UploadOptions::default()
                    .with_part_size(5_000_000)
                    .with_concurrency(1),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
        assert!(!error.is_retryable());
        assert!(!error.to_string().contains("simulator-token"));
        assert!(!error.to_string().contains("b2sim.invalid"));
        let calls = sim.calls();
        assert_eq!(calls.get("b2_upload_part"), None);
        assert_eq!(calls.get("b2_finish_large_file"), None);
        assert_eq!(calls.get("b2_cancel_large_file"), Some(&1));
    }
}

#[test]
fn upload_stream_rustdoc_describes_service_digest_verification() {
    let source = include_str!("../src/files/upload.rs");
    let (docs, _) = source.split_once("pub struct UploadStream").unwrap();
    let (_, docs) = docs.rsplit_once("/// A single-use upload source").unwrap();
    let docs = docs.replace("///", " ");
    let docs = docs.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(docs.contains("a matching real finish digest yields `UploadVerification::Verified`"));
    assert!(
        docs.contains(
            "without a service digest, verification is `UploadVerification::Unavailable`"
        )
    );
}

#[tokio::test]
async fn upload_stream_with_matching_finish_digest_is_verified() {
    let sim = Simulator::new();
    let bucket = sim.seed("stream-finish-digest");
    let matching = "226499fa5550aa7c8bdc9bf23d3019cf42d80ed6";
    let client = client_with_multipart_reply(&sim, MultipartReply::ServiceDigest(matching)).await;
    let bytes = Bytes::from(vec![1; 5_000_001]);
    let stream = b2_sdk::UploadStream::new(futures_util::stream::iter([
        Ok(bytes.slice(..5_000_000)),
        Ok(bytes.slice(5_000_000..)),
    ]));
    let result = client
        .files()
        .upload(
            &bucket,
            "streamed",
            stream,
            UploadOptions::default().with_part_size(5_000_000),
        )
        .await
        .unwrap();
    assert!(!result.file_info.contains_key("large_file_sha1"));
    assert_eq!(result.content_sha1.to_string(), matching);
    assert_eq!(
        result.whole_file_verification(),
        b2_sdk::UploadVerification::Verified
    );
}
