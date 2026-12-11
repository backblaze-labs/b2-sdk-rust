#![cfg(feature = "unstable-data-plane")]
//! Multi-bucket key scope contracts over a scripted transport.
use b2_sdk::keys::CreateKeyOptions;
use b2_sdk::transport::{BoxFuture, HttpTransport, TransportError};
use b2_sdk::types::{BucketId, Capability};
use b2_sdk::{Client, ClientOptions, ErrorKind};
use bytes::Bytes;
use http::{Request, Response};
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
struct Mock(Mutex<Vec<(String, serde_json::Value)>>);
impl HttpTransport for Mock {
    fn execute(
        &self,
        request: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let path = request.uri().path().to_owned();
        let body = if path.ends_with("b2_authorize_account") {
            include_str!("../src/transport/fixtures/authorize_account_master.json")
        } else {
            self.0
                .lock()
                .unwrap()
                .push((path, serde_json::from_slice(request.body()).unwrap()));
            r#"{"accountId":"0123456789ab","applicationKeyId":"key-id","applicationKey":"fake-secret","keyName":"robot","capabilities":["readFiles"],"bucketIds":["a","b"]}"#
        };
        Box::pin(async move { Ok(Response::new(Bytes::copy_from_slice(body.as_bytes()))) })
    }
}
async fn client() -> (Client, Arc<Mock>) {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "key-id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    (client, mock)
}
fn id(value: &str) -> BucketId {
    BucketId::new(value).unwrap()
}

#[tokio::test]
async fn multi_ids_send_bucket_ids_array() {
    let (client, mock) = client().await;
    let options = CreateKeyOptions::builder(vec![Capability::ReadFiles])
        .with_bucket_ids(vec![id("a"), id("b")])
        .build()
        .unwrap();
    let created = client.keys().create("robot", options).await.unwrap();
    assert_eq!(created.key.bucket_ids, vec![id("a"), id("b")]);
    assert_eq!(
        mock.0.lock().unwrap().as_slice(),
        &[(
            "/b2api/v4/b2_create_key".into(),
            serde_json::json!({"accountId":"0123456789ab","keyName":"robot","capabilities":["readFiles"],"bucketIds":["a","b"]})
        )]
    );
}

#[tokio::test]
async fn single_id_downgrades_to_bucket_id() {
    let (client, mock) = client().await;
    let options = CreateKeyOptions::builder(vec![Capability::ReadFiles])
        .with_bucket_ids(vec![id("a")])
        .build()
        .unwrap();
    client.keys().create("robot", options).await.unwrap();
    assert_eq!(
        mock.0.lock().unwrap()[0],
        (
            "/b2api/v3/b2_create_key".into(),
            serde_json::json!({"accountId":"0123456789ab","keyName":"robot","capabilities":["readFiles"],"bucketId":"a"})
        )
    );
}

#[tokio::test]
async fn empty_scope_and_duplicate_ids_rejected_without_requests() {
    let (_client, mock) = client().await;
    for ids in [vec![], vec![id("a"), id("a")]] {
        let err = CreateKeyOptions::builder(vec![])
            .with_bucket_ids(ids)
            .build()
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidConfig);
    }
    assert!(mock.0.lock().unwrap().is_empty());
}

#[test]
fn scope_parses_both_wire_shapes() {
    for (extra, expected, expected_single) in [
        (serde_json::json!({}), vec![], None),
        (
            serde_json::json!({"bucketId":"a"}),
            vec![id("a")],
            Some(id("a")),
        ),
        (
            serde_json::json!({"bucketIds":["a","b"],"bucketId":"c"}),
            vec![id("a"), id("b")],
            None,
        ),
        (
            serde_json::json!({"bucketIds":[],"bucketId":"c"}),
            vec![id("c")],
            Some(id("c")),
        ),
        (
            serde_json::json!({"bucketIds":null,"bucketId":null}),
            vec![],
            None,
        ),
    ] {
        let mut body =
            serde_json::json!({"applicationKeyId":"key-id","keyName":"robot","capabilities":[]});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let key: b2_sdk::keys::Key = serde_json::from_value(body).unwrap();
        assert_eq!(key.bucket_ids, expected);
        assert_eq!(key.bucket_id, expected_single);
    }
}

#[tokio::test]
async fn no_scope_is_account_wide() {
    let (client, mock) = client().await;
    let options = CreateKeyOptions::builder(vec![Capability::ReadFiles])
        .build()
        .unwrap();
    client.keys().create("robot", options).await.unwrap();
    assert_eq!(
        mock.0.lock().unwrap()[0],
        (
            "/b2api/v3/b2_create_key".into(),
            serde_json::json!({"accountId":"0123456789ab","keyName":"robot","capabilities":["readFiles"]})
        )
    );
}

#[tokio::test]
async fn empty_id_is_rejected_before_any_request() {
    let (_client, mock) = client().await;
    assert!(BucketId::new("").is_err());
    let parsed: Result<BucketId, _> = serde_json::from_str("\"\"");
    assert!(parsed.is_err());
    assert!(mock.0.lock().unwrap().is_empty());
}

#[test]
fn prefix_with_explicit_empty_scope_is_rejected() {
    let err = CreateKeyOptions::builder(vec![])
        .with_bucket_ids(vec![])
        .with_name_prefix("path/")
        .build()
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidConfig);
}
