#![cfg(feature = "unstable-data-plane")]
//! Native download URL and authorization contracts through the public client.
use b2_sdk::transport::{BoxFuture, HttpTransport, TransportError};
use b2_sdk::types::{BucketId, BucketName};
use b2_sdk::{Client, ClientOptions, ErrorKind};
use bytes::Bytes;
use http::{Request, Response};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SESSION: &str = "4_0000000000000000000000000_00000000_000000_acct_EXAMPLE_TOKEN";
const TOKEN: &str = "token-canary+/=";
#[derive(Debug, Default)]
struct Mock {
    calls: Mutex<Vec<(String, String, serde_json::Value)>>,
    replies: Mutex<VecDeque<(u16, String)>>,
    auth_count: Mutex<usize>,
}
impl HttpTransport for Mock {
    fn execute(
        &self,
        req: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        let path = req.uri().path().to_owned();
        let response = if path.ends_with("b2_authorize_account") {
            let mut count = self.auth_count.lock().unwrap();
            *count += 1;
            let fixture = include_str!("../src/transport/fixtures/authorize_account_master.json");
            let fixture = if *count > 1 {
                fixture.replace("f000.backblazeb2.com", "f001.backblazeb2.com")
            } else {
                fixture.to_owned()
            };
            let mut fixture: serde_json::Value = serde_json::from_str(&fixture).unwrap();
            fixture["apiInfo"]["storageApi"]["allowed"]["buckets"] =
                serde_json::json!([{ "id": "bucket-id", "name": "test-bucket" }]);
            Response::new(Bytes::from(fixture.to_string()))
        } else {
            self.calls.lock().unwrap().push((
                path,
                req.headers()
                    .get("authorization")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned(),
                serde_json::from_slice(req.body()).unwrap(),
            ));
            let (status, body) = self.replies.lock().unwrap().pop_front().unwrap_or_else(|| (200, format!(r#"{{"authorizationToken":"{TOKEN}","bucketId":"ignored","fileNamePrefix":"ignored"}}"#)));
            Response::builder()
                .status(status)
                .body(Bytes::from(body))
                .unwrap()
        };
        Box::pin(async move { Ok(response) })
    }
}
async fn setup() -> (Client, Arc<Mock>) {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "id",
        "key",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    (client, mock)
}
fn bucket() -> BucketName {
    BucketName::new("test-bucket").unwrap()
}
fn bound_bucket(client: &Client) -> b2_sdk::types::bucket::BucketRef {
    client.allowed_bucket_ref(&bucket_id()).unwrap()
}
fn bucket_id() -> BucketId {
    BucketId::new("bucket-id").unwrap()
}

#[tokio::test]
async fn native_url_encoding_and_host() {
    let (client, mock) = setup().await;
    assert_eq!(
        client
            .urls()
            .download_url(&bucket(), "a b+c/é.txt")
            .unwrap(),
        "https://f000.backblazeb2.com/file/test-bucket/a%20b%2Bc/%C3%A9.txt"
    );
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn malformed_authorization_success_is_rejected_without_echoing_the_payload() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        200,
        r#"{"authorizationToken":["download-token-canary"]}"#.into(),
    ));
    let error = client
        .urls()
        .auth_token(&bucket_id(), "photo.png", Duration::from_secs(60))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Serialization);
    assert!(!format!("{error:?}").contains("download-token-canary"));
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}
#[tokio::test]
async fn native_url_by_id_and_empty_rejection() {
    let (client, _) = setup().await;
    assert_eq!(
        client.urls().download_url_by_id("a+b/é").unwrap(),
        "https://f000.backblazeb2.com/b2api/v4/b2_download_file_by_id?fileId=a%2Bb%2F%C3%A9"
    );
    assert_eq!(
        client.urls().download_url_by_id("").unwrap_err().kind(),
        ErrorKind::InvalidConfig
    );
}
#[tokio::test]
async fn auth_token_request_body_and_response() {
    let (client, mock) = setup().await;
    let token = client
        .urls()
        .auth_token(&bucket_id(), "dir/prefix", Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(token.expose(), TOKEN);
    assert_eq!(
        &*mock.calls.lock().unwrap(),
        &[(
            "/b2api/v4/b2_get_download_authorization".into(),
            SESSION.into(),
            serde_json::json!({"bucketId":"bucket-id","fileNamePrefix":"dir/prefix","validDurationInSeconds":60})
        )]
    );
}
#[tokio::test]
async fn auth_token_lifetime_table() {
    let (client, mock) = setup().await;
    for (duration, expected, server_accepts) in [
        (Duration::ZERO, 0, false),
        (Duration::from_secs(1), 1, true),
        (Duration::from_millis(1900), 1, true),
        (Duration::from_secs(604800), 604800, true),
        (Duration::from_secs(604801), 604801, false),
        (Duration::from_secs(86_399_999), 86_399_999, false),
    ] {
        if !server_accepts {
            mock.replies.lock().unwrap().push_back((
                400,
                r#"{"status":400,"code":"bad_request","message":"invalid duration"}"#.into(),
            ));
        }
        let result = client.urls().auth_token(&bucket_id(), "x", duration).await;
        if server_accepts {
            assert!(result.is_ok());
        } else {
            let error = result.unwrap_err();
            assert_eq!(
                (error.kind(), error.status(), error.b2_code()),
                (ErrorKind::Api, Some(400), Some("bad_request"))
            );
        }
        assert_eq!(
            mock.calls.lock().unwrap().last().unwrap().2["validDurationInSeconds"],
            expected
        );
    }
    let before = mock.calls.lock().unwrap().len();
    for duration in [
        Duration::from_millis(500),
        Duration::from_secs(86_400_000),
        Duration::MAX,
    ] {
        assert_eq!(
            client
                .urls()
                .auth_token(&bucket_id(), "x", duration)
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidConfig
        );
    }
    assert_eq!(mock.calls.lock().unwrap().len(), before);
}
#[tokio::test]
async fn auth_url_includes_token_and_disposition() {
    let (client, mock) = setup().await;
    let url = client
        .urls()
        .auth_url(
            &bound_bucket(&client),
            "a b+c/é.txt",
            Duration::from_secs(60),
            Some("attachment; filename=a b.txt"),
        )
        .await
        .unwrap();
    assert_eq!(
        url.expose(),
        "https://f000.backblazeb2.com/file/test-bucket/a%20b%2Bc/%C3%A9.txt?Authorization=token-canary%2B%2F%3D&b2ContentDisposition=attachment%3B+filename%3Da+b.txt"
    );
    assert_eq!(
        mock.calls.lock().unwrap()[0].2,
        serde_json::json!({"bucketId":"bucket-id","fileNamePrefix":"a b+c/é.txt","validDurationInSeconds":60,"b2ContentDisposition":"attachment; filename=a b.txt"})
    );
    let url = client
        .urls()
        .auth_url(&bound_bucket(&client), "name", Duration::from_secs(1), None)
        .await
        .unwrap();
    assert_eq!(
        url.expose(),
        "https://f000.backblazeb2.com/file/test-bucket/name?Authorization=token-canary%2B%2F%3D"
    );
}
#[tokio::test]
async fn auth_url_rejects_crlf_disposition() {
    let (client, mock) = setup().await;
    for value in ["a\rb", "a\nb"] {
        let err = client
            .urls()
            .auth_url(
                &bound_bucket(&client),
                "name",
                Duration::from_secs(1),
                Some(value),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidConfig);
    }
    assert!(mock.calls.lock().unwrap().is_empty());
}
#[tokio::test]
async fn download_token_and_authorized_url_canary_not_leaked() {
    let (client, mock) = setup().await;
    let token = client
        .urls()
        .auth_token(&bucket_id(), "name", Duration::from_secs(1))
        .await
        .unwrap();
    let url = client
        .urls()
        .auth_url(&bound_bucket(&client), "name", Duration::from_secs(1), None)
        .await
        .unwrap();
    assert_eq!(token.to_string(), "[REDACTED]");
    assert_eq!(url.to_string(), "[REDACTED]");
    for rendered in [
        format!("{token:?}"),
        format!("{token}"),
        format!("{url:?}"),
        format!("{url}"),
    ] {
        assert!(!rendered.contains(TOKEN));
        assert!(!rendered.contains("token-canary"));
    }
    mock.replies.lock().unwrap().push_back((
        403,
        format!(r#"{{"code":"access_denied","message":"{TOKEN} {SESSION}"}}"#),
    ));
    let error = client
        .urls()
        .auth_token(&bucket_id(), "name", Duration::from_secs(1))
        .await
        .unwrap_err();
    for rendered in [format!("{error:?}"), format!("{error}")] {
        assert!(!rendered.contains(TOKEN));
        assert!(!rendered.contains(SESSION));
    }
}
#[test]
fn rustdoc_mentions_prefix_scope_and_bearer() {
    let docs = include_str!("../src/urls.rs").to_ascii_lowercase();
    assert!(docs.contains("prefix-scoped"));
    assert!(docs.contains("bearer credential"));
}
#[tokio::test]
async fn auth_token_refreshes_once_on_401() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        401,
        r#"{"status":401,"code":"expired_auth_token","message":"expired"}"#.into(),
    ));
    assert_eq!(
        client
            .urls()
            .auth_token(&bucket_id(), "x", Duration::from_secs(1))
            .await
            .unwrap()
            .expose(),
        TOKEN
    );
    assert_eq!(*mock.auth_count.lock().unwrap(), 2);
    assert_eq!(mock.calls.lock().unwrap().len(), 2);
}
#[tokio::test]
async fn auth_token_permanent_errors_are_not_retried() {
    for (status, code) in [
        (401, "unauthorized"),
        (403, "unauthorized"),
        (400, "bad_request"),
    ] {
        let (client, mock) = setup().await;
        mock.replies.lock().unwrap().push_back((
            status,
            format!(
                r#"{{"status":{status},"code":"{code}","message":"denied {SESSION} {TOKEN}"}}"#
            ),
        ));
        let err = client
            .urls()
            .auth_token(&bucket_id(), "x", Duration::from_secs(1))
            .await
            .unwrap_err();
        assert_eq!(
            (err.kind(), err.status(), err.b2_code()),
            (ErrorKind::Api, Some(status), Some(code))
        );
        assert_eq!(mock.calls.lock().unwrap().len(), 1);
        assert_eq!(*mock.auth_count.lock().unwrap(), 1);
        assert!(!format!("{err:?} {err}").contains(TOKEN));
        assert!(!format!("{err:?} {err}").contains(SESSION));
    }
}
#[tokio::test]
async fn built_urls_never_contain_session_token() {
    let (client, _) = setup().await;
    let plain = client.urls().download_url(&bucket(), "name").unwrap();
    let by_id = client.urls().download_url_by_id("id").unwrap();
    let authorized = client
        .urls()
        .auth_url(&bound_bucket(&client), "name", Duration::from_secs(1), None)
        .await
        .unwrap();
    for value in [&plain, &by_id, authorized.expose()] {
        assert!(!value.contains(SESSION));
    }
}

#[tokio::test]
async fn authorized_url_uses_host_from_refreshed_session() {
    let (client, mock) = setup().await;
    mock.replies.lock().unwrap().push_back((
        401,
        r#"{"status":401,"code":"expired_auth_token","message":"expired"}"#.into(),
    ));
    let url = client
        .urls()
        .auth_url(&bound_bucket(&client), "name", Duration::from_secs(1), None)
        .await
        .unwrap();
    assert!(url.expose().starts_with("https://f001.backblazeb2.com/"));
    assert_eq!(*mock.auth_count.lock().unwrap(), 2);
}

#[test]
fn authorized_url_spec_describes_both_bucket_identifiers() {
    let spec = include_str!("../docs/product-specs/features/urls-native-download/spec.md");
    assert!(spec.contains("urls().auth_url(bucket, name, ttl, disposition)"));
    assert!(spec.contains("matched ID and name of the same bucket"));
}

#[tokio::test]
async fn dot_segments_preserve_bucket_and_authorized_prefix() {
    let (client, mock) = setup().await;
    for name in [".", "..", "../private-bucket/secret.txt", "a/./b", "a/../b"] {
        let url = client.urls().download_url(&bucket(), name).unwrap();
        assert_eq!(
            url,
            format!("https://f000.backblazeb2.com/file/test-bucket/{name}")
        );
        let authorized = client
            .urls()
            .auth_url(&bound_bucket(&client), name, Duration::from_secs(1), None)
            .await
            .unwrap();
        assert!(
            authorized
                .expose()
                .starts_with(&format!("{url}?Authorization="))
        );
        assert_eq!(
            mock.calls.lock().unwrap().last().unwrap().2["fileNamePrefix"],
            name
        );
    }
    assert_eq!(mock.calls.lock().unwrap().len(), 5);
}

#[tokio::test]
async fn native_download_url_preserves_dot_segments_and_encoding() {
    let (client, mock) = setup().await;
    for (name, encoded) in [
        ("a/../b", "a/../b"),
        ("./x", "./x"),
        ("a//b", "a//b"),
        ("a b/é", "a%20b/%C3%A9"),
    ] {
        let url = client.urls().download_url(&bucket(), name).unwrap();
        assert_eq!(
            url,
            format!("https://f000.backblazeb2.com/file/test-bucket/{encoded}")
        );
    }
    assert!(mock.calls.lock().unwrap().is_empty());
}
