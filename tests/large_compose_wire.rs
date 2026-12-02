#![cfg(feature = "unstable-data-plane")]
use b2_sdk::files::compose::{ComposeOptions, ComposePart};
use b2_sdk::files::copy::CopyRange;
use b2_sdk::transport::{BoxFuture, HttpTransport, RequestBody, TransportError};
use b2_sdk::types::{BucketId, FileId};
use b2_sdk::{Client, ClientOptions};
use bytes::Bytes;
use futures_util::StreamExt;
use http::{Request, Response};
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
struct FixtureTransport {
    calls: Mutex<Vec<(String, serde_json::Value)>>,
}
impl HttpTransport for FixtureTransport {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let name = request.uri().path().rsplit('/').next().unwrap().to_owned();
        let body = serde_json::from_slice(request.body()).unwrap_or(serde_json::Value::Null);
        self.calls.lock().unwrap().push((name.clone(), body));
        let response = match name.as_str() {
            "b2_authorize_account" => include_str!("fixtures/v4/authorize_account_master.json"),
            "b2_start_large_file" => include_str!("fixtures/synthetic/compose/start.json"),
            "b2_copy_part" => include_str!("fixtures/synthetic/compose/copy_part.json"),
            "b2_get_upload_part_url" => {
                r#"{"fileId":"fixture-large","uploadUrl":"https://pod-000-1000-00.backblaze.com/upload/part/fixture-large","authorizationToken":"fixture-upload-token"}"#
            }
            "b2_finish_large_file" => include_str!("fixtures/synthetic/compose/finish.json"),
            "b2_cancel_large_file" => include_str!("fixtures/synthetic/compose/cancel.json"),
            _ => panic!("unexpected endpoint {name}"),
        };
        Box::pin(async move { Ok(Response::new(Bytes::from_static(response.as_bytes()))) })
    }
    fn execute_upload(
        &self,
        request: Request<RequestBody>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        assert_eq!(request.headers()["x-bz-part-number"], "2");
        assert_eq!(
            request.headers()["x-bz-content-sha1"],
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        self.calls
            .lock()
            .unwrap()
            .push(("b2_upload_part".into(), serde_json::Value::Null));
        Box::pin(async move {
            let mut body = request.into_body();
            let mut bytes = Vec::new();
            while let Some(chunk) = body.next().await {
                bytes.extend_from_slice(&chunk.map_err(|e| TransportError::new(e.to_string()))?);
            }
            assert_eq!(bytes, b"abc");
            Ok(Response::new(Bytes::from_static(include_bytes!(
                "fixtures/synthetic/compose/upload_part.json"
            ))))
        })
    }
}
#[tokio::test]
async fn documented_compose_wire_fixtures_decode_and_send_ordered_hashes() {
    let transport = Arc::new(FixtureTransport::default());
    let client = Client::new(
        "id",
        "test-key",
        ClientOptions::new().transport(transport.clone()),
    )
    .await
    .unwrap();
    let bucket = BucketId::new("4a48fe8875c6214145260818").unwrap();
    let parts = vec![
        ComposePart::copy(
            FileId::new("fixture-source").unwrap(),
            Some(CopyRange::new(0, 4_999_999).unwrap()),
        ),
        ComposePart::upload(Box::new(std::io::Cursor::new(b"abc".to_vec())), 3),
    ];
    let file = client
        .files()
        .compose(&bucket, "output", parts, ComposeOptions::default())
        .await
        .unwrap();
    assert_eq!(file.file_id.as_str(), "fixture-large");
    assert_eq!(file.content_length, 5_000_003);
    let calls = transport.calls.lock().unwrap();
    let finish = calls
        .iter()
        .find(|(name, _)| name == "b2_finish_large_file")
        .unwrap();
    assert_eq!(
        finish.1["partSha1Array"],
        serde_json::json!([
            "0123456789012345678901234567890123456789",
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        ])
    );
    let copy = calls
        .iter()
        .find(|(name, _)| name == "b2_copy_part")
        .unwrap();
    assert_eq!(copy.1["range"], "bytes=0-4999999");
}
