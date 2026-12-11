#![cfg(all(feature = "unstable-data-plane", feature = "simulator"))]
//! Bucket CORS contracts over the public API and offline simulator.
#![allow(clippy::field_reassign_with_default)]

use b2_sdk::buckets::cors::{CorsOperation, CorsRule};
use b2_sdk::buckets::{BucketCreate, BucketUpdate};
use b2_sdk::transport::{BoxFuture, HttpTransport, Simulator, TransportError};
use b2_sdk::{Client, ClientOptions, ErrorKind};
use bytes::Bytes;
use http::{Request, Response};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[derive(Debug)]
struct Capture {
    simulator: Simulator,
    calls: Mutex<Vec<(String, Value)>>,
    reject_update: Mutex<bool>,
}
impl HttpTransport for Capture {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let path = request.uri().path().to_owned();
        if !path.ends_with("b2_authorize_account") {
            self.calls.lock().unwrap().push((
                path.clone(),
                serde_json::from_slice(request.body()).unwrap(),
            ));
        }
        if path.ends_with("b2_update_bucket") && *self.reject_update.lock().unwrap() {
            return Box::pin(async {
                Ok(Response::builder()
                    .status(400)
                    .body(Bytes::from_static(
                        br#"{"code":"bad_request","message":"bad CORS rule"}"#,
                    ))
                    .unwrap())
            });
        }
        self.simulator.execute(request)
    }
}
async fn setup() -> (Client, Arc<Capture>) {
    let mock = Arc::new(Capture {
        simulator: Simulator::new(),
        calls: Mutex::new(Vec::new()),
        reject_update: Mutex::new(false),
    });
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new()
            .with_transport(mock.clone())
            .with_api_base("http://b2sim.invalid")
            .with_danger_accept_any_host(),
    )
    .await
    .unwrap();
    (client, mock)
}
fn rule() -> CorsRule {
    CorsRule::new(
        "web",
        vec!["https://example.com".into()],
        vec![CorsOperation::DownloadByName],
        60,
    )
    .with_allowed_headers(vec!["range".into()])
    .with_expose_headers(vec!["x-bz-content-sha1".into()])
}
#[test]
fn bucket_cors_r1_serde_roundtrip_v4_fixture() {
    let value = json!({"corsRuleName":"web","allowedOrigins":["https://example.com"],"allowedOperations":["b2_download_file_by_name"],"allowedHeaders":["range"],"exposeHeaders":["x-bz-content-sha1"],"maxAgeSeconds":60});
    assert_eq!(serde_json::to_value(rule()).unwrap(), value);
    assert_eq!(
        serde_json::to_value(serde_json::from_value::<CorsRule>(value.clone()).unwrap()).unwrap(),
        value
    );
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/v4/list_buckets_full_settings.json")).unwrap();
    let raw = fixture["buckets"][0]["corsRules"][0].clone();
    assert_eq!(
        serde_json::to_value(serde_json::from_value::<CorsRule>(raw.clone()).unwrap()).unwrap(),
        raw
    );
    let minimal = json!({"corsRuleName":"web"});
    assert_eq!(
        serde_json::to_value(serde_json::from_value::<CorsRule>(minimal.clone()).unwrap()).unwrap(),
        minimal
    );
}
#[tokio::test]
async fn bucket_cors_r2_create_sends_rules() {
    let (client, mock) = setup().await;
    let attrs = BucketCreate::default()
        .with_cors_rules(vec![rule()])
        .unwrap();
    let bucket = client
        .buckets()
        .create("cors-demo", attrs)
        .await
        .unwrap()
        .bucket;
    assert_eq!(bucket.typed_cors_rules().unwrap(), vec![rule()]);
    let calls = mock.calls.lock().unwrap();
    let body = &calls
        .iter()
        .find(|(path, _)| path.ends_with("b2_create_bucket"))
        .unwrap()
        .1;
    assert_eq!(
        body["corsRules"],
        json!([serde_json::to_value(rule()).unwrap()])
    );
}
#[tokio::test]
async fn bucket_cors_r3_none_omits_key_and_keeps_rules() {
    let (client, mock) = setup().await;
    let bucket = client
        .buckets()
        .create(
            "cors-keep",
            BucketCreate::default()
                .with_cors_rules(vec![rule()])
                .unwrap(),
        )
        .await
        .unwrap()
        .bucket;
    let after = client
        .buckets()
        .update(&bucket.bucket_id, BucketUpdate::default())
        .await
        .unwrap();
    assert_eq!(after.typed_cors_rules().unwrap(), vec![rule()]);
    let calls = mock.calls.lock().unwrap();
    assert!(calls.last().unwrap().1.get("corsRules").is_none());
}
#[tokio::test]
async fn bucket_cors_r4_empty_vec_sends_empty_array() {
    let (client, mock) = setup().await;
    let bucket = client
        .buckets()
        .create(
            "cors-clear",
            BucketCreate::default()
                .with_cors_rules(vec![rule()])
                .unwrap(),
        )
        .await
        .unwrap()
        .bucket;
    let after = client
        .buckets()
        .update(
            &bucket.bucket_id,
            BucketUpdate::default().with_cors_rules(vec![]).unwrap(),
        )
        .await
        .unwrap();
    assert!(after.typed_cors_rules().unwrap().is_empty());
    assert_eq!(
        mock.calls.lock().unwrap().last().unwrap().1["corsRules"],
        json!([])
    );
}
#[tokio::test]
async fn bucket_cors_r5_invalid_rules_rejected_no_calls() {
    let (client, mock) = setup().await;
    let id = mock.simulator.seed("existing-cors");
    let valid = serde_json::to_value(rule()).unwrap();
    let cases = [
        json!({"corsRuleName":"","allowedOrigins":["*"],"allowedOperations":["b2_download_file_by_name"],"maxAgeSeconds":0}),
        json!({"corsRuleName":"x","allowedOrigins":[],"allowedOperations":["b2_download_file_by_name"],"maxAgeSeconds":0}),
        json!({"corsRuleName":"x","allowedOrigins":["*"],"allowedOperations":[],"maxAgeSeconds":0}),
        json!({"corsRuleName":"x","allowedOrigins":["*"],"allowedOperations":["b2_download_file_by_name"]}),
    ];
    for raw in cases
        .into_iter()
        .map(|v| vec![v])
        .chain(std::iter::once(vec![valid.clone(), valid]))
    {
        let create = BucketCreate {
            cors_rules: Some(raw.clone()),
            ..Default::default()
        };
        let error = client
            .buckets()
            .create("existing-cors", create)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
        let update = {
            let mut update = BucketUpdate::default();
            update.cors_rules = Some(raw);
            update
        };
        let error = client.buckets().update(&id, update).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
    }
    assert!(mock.calls.lock().unwrap().is_empty());
}
#[test]
fn bucket_cors_r6_unknown_operation_maps_other_and_roundtrips() {
    let value = json!({"corsRuleName":"web","allowedOrigins":["*"],"allowedOperations":["future_operation"],"maxAgeSeconds":0,"futureMember":"kept"});
    let rule: CorsRule = serde_json::from_value(value.clone()).unwrap();
    assert!(
        matches!(&rule.operations()[0], CorsOperation::Other(value) if value == "future_operation")
    );
    assert_eq!(serde_json::to_value(rule).unwrap(), value);
}
#[test]
fn bucket_cors_r7_max_age_option_u32() {
    let value = json!({"corsRuleName":"web","allowedOrigins":["*"],"allowedOperations":["b2_download_file_by_name"],"maxAgeSeconds":0});
    let rule: CorsRule = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(rule.max_age_seconds(), Some(0));
    assert_eq!(serde_json::to_value(rule).unwrap(), value);
    assert!(serde_json::from_value::<CorsRule>(json!({"corsRuleName":"web","allowedOrigins":["*"],"allowedOperations":["b2_download_file_by_name"],"maxAgeSeconds":-1})).is_err());
}
#[tokio::test]
async fn bucket_cors_r8_service_error_unchanged() {
    let (client, mock) = setup().await;
    let id = mock.simulator.seed("cors-error");
    *mock.reject_update.lock().unwrap() = true;
    let err = client
        .buckets()
        .update(
            &id,
            BucketUpdate::default()
                .with_cors_rules(vec![rule()])
                .unwrap(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Api);
    assert_eq!(err.b2_code(), Some("bad_request"));
    assert!(err.to_string().contains("bad CORS rule"));
}

#[test]
fn bucket_cors_known_operation_wire_names() {
    for (operation, expected) in [
        (CorsOperation::DownloadByName, "b2_download_file_by_name"),
        (CorsOperation::DownloadById, "b2_download_file_by_id"),
        (CorsOperation::UploadFile, "b2_upload_file"),
        (CorsOperation::UploadPart, "b2_upload_part"),
        (CorsOperation::S3DeleteObject, "s3_delete"),
        (CorsOperation::S3GetObject, "s3_get"),
        (CorsOperation::S3HeadObject, "s3_head"),
        (CorsOperation::S3PutObject, "s3_put"),
    ] {
        assert_eq!(serde_json::to_value(&operation).unwrap(), expected);
        assert_eq!(
            serde_json::from_value::<CorsOperation>(json!(expected)).unwrap(),
            operation
        );
    }
}
