#![cfg(feature = "unstable-data-plane")]
use b2_sdk::buckets::notifications::{
    CustomHeader, NotificationEvent, NotificationRule, NotificationTarget, WebhookTarget,
};
use serde_json::json;

#[test]
fn notifications_r4_serialization_shape() {
    let target = WebhookTarget::new("https://example.invalid/hook")
        .with_custom_headers(vec![CustomHeader::new("X-Custom", "secret-header-canary")])
        .with_signing_secret("0123456789abcdef0123456789abcdef")
        .with_max_events_per_batch(10);
    let rule = NotificationRule::new(
        "alerts",
        vec![NotificationEvent::ObjectCreatedUpload],
        NotificationTarget::Webhook(target),
    );
    assert_eq!(
        serde_json::to_value(&rule).unwrap(),
        json!({"name":"alerts","eventTypes":["b2:ObjectCreated:Upload"],"isEnabled":true,"objectNamePrefix":"","targetConfiguration":{"targetType":"webhook","url":"https://example.invalid/hook","customHeaders":[{"name":"X-Custom","value":"secret-header-canary"}],"hmacSha256SigningSecret":"0123456789abcdef0123456789abcdef","maxEventsPerBatch":10}})
    );
    let rendered = format!("{rule:?}");
    for expected in [
        "alerts",
        "Webhook",
        "CustomHeader",
        "X-Custom",
        "[REDACTED]",
    ] {
        assert!(rendered.contains(expected), "{rendered}");
    }
    assert!(!rendered.contains("https://example.invalid/hook"));
    assert!(!rendered.contains("secret-header-canary"));
    assert!(!rendered.contains("0123456789abcdef0123456789abcdef"));
    let no_secret = NotificationRule::new(
        "empty",
        vec![],
        NotificationTarget::Webhook(WebhookTarget::new("https://example.invalid")),
    );
    let encoded = serde_json::to_value(no_secret).unwrap();
    assert!(encoded.get("isSuspended").is_none());
    assert!(encoded.get("suspensionReason").is_none());
    assert!(
        encoded["targetConfiguration"]
            .get("hmacSha256SigningSecret")
            .is_none()
    );
    assert!(encoded.get("maxEventsPerBatch").is_none());
}

use b2_sdk::transport::{BoxFuture, HttpTransport, TransportError};
use b2_sdk::types::BucketId;
use b2_sdk::{Client, ClientOptions};
use bytes::Bytes;
use http::{Request, Response};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
#[derive(Debug, Default)]
struct Mock {
    calls: Mutex<Vec<(http::Method, String, Value)>>,
    responses: Mutex<VecDeque<(u16, Value)>>,
    auth_count: Mutex<usize>,
    transport_error: Mutex<bool>,
}
impl HttpTransport for Mock {
    fn execute(
        &self,
        req: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        if req.uri().path().ends_with("b2_authorize_account") {
            *self.auth_count.lock().unwrap() += 1;
            return Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            });
        }
        let body = if req.body().is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(req.body()).unwrap()
        };
        self.calls.lock().unwrap().push((
            req.method().clone(),
            req.uri().path_and_query().unwrap().as_str().to_owned(),
            body,
        ));
        if *self.transport_error.lock().unwrap() {
            return Box::pin(async {
                Err(TransportError::new(
                    "header-secret-canary 0123456789abcdef0123456789abcdef",
                ))
            });
        }
        let (status, body) = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or((200, json!({"eventNotificationRules":[]})));
        Box::pin(async move {
            Ok(Response::builder()
                .status(status)
                .body(Bytes::from(body.to_string()))
                .unwrap())
        })
    }
}
async fn setup() -> (Client, Arc<Mock>) {
    let mock = Arc::new(Mock::default());
    let client = Client::new(
        "id",
        "secret",
        ClientOptions::new().with_transport(mock.clone()),
    )
    .await
    .unwrap();
    (client, mock)
}
#[tokio::test]
async fn notifications_r1_get_query_and_parse_suspended() {
    let (client, mock) = setup().await;
    mock.responses.lock().unwrap().push_back((200, json!({"eventNotificationRules":[{"name":"rule","eventTypes":["b2:ObjectCreated:Upload"],"isEnabled":true,"objectNamePrefix":"","targetConfiguration":{"targetType":"webhook","url":"https://example.invalid"},"isSuspended":true,"suspensionReason":"service suspension"}]})));
    let rules = client
        .buckets()
        .notification_rules(&BucketId::new("bucket +/é").unwrap())
        .await
        .unwrap();
    assert_eq!(rules.len(), 1);
    assert!(rules[0].is_suspended);
    assert_eq!(
        rules[0].suspension_reason.as_deref(),
        Some("service suspension")
    );
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, http::Method::GET);
    assert_eq!(
        calls[0].1,
        "/b2api/v4/b2_get_bucket_notification_rules?bucketId=bucket+%2B%2F%C3%A9"
    );
    assert!(calls[0].2.is_null());
}
#[tokio::test(start_paused = true)]
async fn notification_get_refreshes_401_and_retries_503() {
    let (client, mock) = setup().await;
    mock.responses.lock().unwrap().extend([
        (
            401,
            json!({"code":"expired_auth_token","message":"expired"}),
        ),
        (503, json!({"code":"service_unavailable","message":"retry"})),
        (200, json!({"eventNotificationRules":[]})),
    ]);
    assert!(
        client
            .buckets()
            .notification_rules(&BucketId::new("bucket").unwrap())
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(*mock.auth_count.lock().unwrap(), 2);
    assert_eq!(mock.calls.lock().unwrap().len(), 3);
}

fn rule(name: &str) -> NotificationRule {
    NotificationRule::new(
        name,
        vec![NotificationEvent::ObjectCreatedUpload],
        NotificationTarget::Webhook(
            WebhookTarget::new("https://example.invalid/hook")
                .with_custom_headers(vec![CustomHeader::new("X-Token", "header-secret-canary")])
                .with_signing_secret("0123456789abcdef0123456789abcdef"),
        ),
    )
}
#[tokio::test]
async fn notifications_r2_set_body_and_returned_rules() {
    let (client, mock) = setup().await;
    let input = rule("rule");
    let response_rule = json!({"name":"rule","eventTypes":["b2:ObjectCreated:Upload"],"isEnabled":true,"objectNamePrefix":"","targetConfiguration":{"targetType":"webhook","url":"https://example.invalid/hook","customHeaders":[{"name":"X-Token","value":"header-secret-canary"}],"hmacSha256SigningSecret":"0123456789abcdef0123456789abcdef"},"isSuspended":false});
    mock.responses
        .lock()
        .unwrap()
        .push_back((200, json!({"eventNotificationRules":[response_rule]})));
    let result = client
        .buckets()
        .set_notification_rules(&BucketId::new("bucket").unwrap(), vec![input.clone()])
        .await
        .unwrap();
    assert_eq!(result, vec![input]);
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls[0].0, http::Method::POST);
    assert!(calls[0].1.ends_with("b2_set_bucket_notification_rules"));
    assert_eq!(calls[0].2["bucketId"], "bucket");
    assert_eq!(
        calls[0].2["eventNotificationRules"][0]["targetConfiguration"]["hmacSha256SigningSecret"],
        "0123456789abcdef0123456789abcdef"
    );
    assert_eq!(
        calls[0].2["eventNotificationRules"][0]["targetConfiguration"]["customHeaders"][0]["value"],
        "header-secret-canary"
    );
}
#[tokio::test]
async fn notifications_r3_empty_clears_with_empty_array() {
    let (client, mock) = setup().await;
    assert!(
        client
            .buckets()
            .set_notification_rules(&BucketId::new("bucket").unwrap(), vec![])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        mock.calls.lock().unwrap()[0].2["eventNotificationRules"],
        json!([])
    );
}
#[tokio::test]
async fn notifications_r5_invalid_names_rejected_no_calls() {
    let (client, mock) = setup().await;
    for rules in [vec![rule("")], vec![rule("same"), rule("same")]] {
        let error = client
            .buckets()
            .set_notification_rules(&BucketId::new("bucket").unwrap(), rules)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), b2_sdk::ErrorKind::InvalidConfig);
    }
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[test]
fn notifications_r9_unknown_target_and_event_type() {
    let raw = json!({"name":"future","futureRule":"rule-extra-canary","eventTypes":["b2:Future:Event"],"isEnabled":false,"objectNamePrefix":"prefix/","targetConfiguration":{"targetType":"future-target","futureSecret":"unknown-secret-canary"},"isSuspended":true,"suspensionReason":"sensitive response text"});
    let parsed: NotificationRule = serde_json::from_value(raw).unwrap();
    assert!(
        matches!(&parsed.event_types[0], NotificationEvent::Other(value) if value == "b2:Future:Event")
    );
    assert!(
        matches!(&parsed.target_configuration, NotificationTarget::Other(value) if value.target_type() == "future-target")
    );
    assert!(parsed.is_suspended);
    let encoded = serde_json::to_value(&parsed).unwrap();
    assert_eq!(
        encoded["targetConfiguration"]["targetType"],
        "future-target"
    );
    assert_eq!(
        encoded["targetConfiguration"]["futureSecret"],
        "unknown-secret-canary"
    );
    assert!(!format!("{parsed:?}").contains("unknown-secret-canary"));
    assert_eq!(encoded["futureRule"], "rule-extra-canary");
    assert!(!format!("{parsed:?}").contains("rule-extra-canary"));
    assert_eq!(encoded["eventTypes"][0], "b2:Future:Event");
    assert!(encoded.get("isSuspended").is_none());
    assert!(encoded.get("suspensionReason").is_none());
    assert!(!format!("{parsed:?}").contains("sensitive response text"));
}
#[tokio::test(start_paused = true)]
async fn notifications_r6_secret_never_formatted_canary() {
    use std::error::Error as _;
    let (client, mock) = setup().await;
    let request = rule("canary-check");
    for status in [400, 503] {
        for _ in 0..5 {
            mock.responses.lock().unwrap().push_back((
                status,
                json!({"code":"header-secret-canary","message":"0123456789abcdef0123456789abcdef"}),
            ));
        }
        let error = client
            .buckets()
            .set_notification_rules(&BucketId::new("bucket").unwrap(), vec![request.clone()])
            .await
            .unwrap_err();
        let rendered = format!(
            "{error} {error:?} {}",
            error.source().map_or_else(String::new, ToString::to_string)
        );
        assert!(!rendered.contains("header-secret-canary"));
        assert!(!rendered.contains("0123456789abcdef0123456789abcdef"));
        mock.responses.lock().unwrap().clear();
    }
    *mock.transport_error.lock().unwrap() = true;
    let error = client
        .buckets()
        .set_notification_rules(&BucketId::new("bucket").unwrap(), vec![request])
        .await
        .unwrap_err();
    let rendered = format!(
        "{error} {error:?} {}",
        error.source().map_or_else(String::new, ToString::to_string)
    );
    assert!(!rendered.contains("header-secret-canary"));
    assert!(!rendered.contains("0123456789abcdef0123456789abcdef"));
}

#[derive(Debug, Default)]
struct RaceMock {
    rules: Mutex<std::collections::HashMap<String, Vec<Value>>>,
    hold_first: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
impl HttpTransport for RaceMock {
    fn execute(
        &self,
        req: Request<Bytes>,
    ) -> BoxFuture<'_, Result<Response<Bytes>, TransportError>> {
        if req.uri().path().ends_with("b2_authorize_account") {
            return Box::pin(async {
                Ok(Response::new(Bytes::copy_from_slice(include_bytes!(
                    "../src/transport/fixtures/authorize_account_master.json"
                ))))
            });
        }
        let path = req.uri().path().to_owned();
        let method = req.method().clone();
        let bucket = if method == http::Method::GET {
            req.uri()
                .query()
                .unwrap()
                .strip_prefix("bucketId=")
                .unwrap()
                .to_owned()
        } else {
            serde_json::from_slice::<Value>(req.body()).unwrap()["bucketId"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let body: Value = if method == http::Method::POST {
            serde_json::from_slice(req.body()).unwrap()
        } else {
            Value::Null
        };
        Box::pin(async move {
            if path.ends_with("b2_get_bucket_notification_rules") {
                let rules = self
                    .rules
                    .lock()
                    .unwrap()
                    .get(&bucket)
                    .cloned()
                    .unwrap_or_default();
                return Ok(Response::new(Bytes::from(
                    json!({"eventNotificationRules":rules}).to_string(),
                )));
            }
            assert!(path.ends_with("b2_set_bucket_notification_rules"));
            if self
                .hold_first
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                self.entered.notify_one();
                self.release.notified().await;
            }
            let rules = body["eventNotificationRules"].as_array().unwrap().clone();
            self.rules.lock().unwrap().insert(bucket, rules.clone());
            Ok(Response::new(Bytes::from(
                json!({"eventNotificationRules":rules}).to_string(),
            )))
        })
    }
}
async fn race_client(mock: Arc<RaceMock>) -> Client {
    Client::new("id", "secret", ClientOptions::new().with_transport(mock))
        .await
        .unwrap()
}
#[tokio::test]
async fn notifications_r7_concurrent_update_rules_serialized() {
    let mock = Arc::new(RaceMock::default());
    mock.hold_first
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let a = race_client(mock.clone()).await;
    let b = race_client(mock.clone()).await;
    let first = tokio::spawn(async move {
        a.buckets()
            .update_rules(&BucketId::new("same-bucket").unwrap(), |rules| {
                rules.push(rule("first"));
                Ok::<(), &'static str>(())
            })
            .await
            .unwrap();
    });
    mock.entered.notified().await;
    let second = tokio::spawn(async move {
        b.buckets()
            .update_rules(&BucketId::new("same-bucket").unwrap(), |rules| {
                rules.push(rule("second"));
                Ok::<(), &'static str>(())
            })
            .await
            .unwrap();
    });
    tokio::task::yield_now().await;
    let c = race_client(mock.clone()).await;
    let third = tokio::spawn(async move {
        c.buckets()
            .update_rules(&BucketId::new("same-bucket").unwrap(), |rules| {
                rules.push(rule("third"));
                Ok::<(), &'static str>(())
            })
            .await
            .unwrap();
    });
    mock.release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        first.await.unwrap();
        second.await.unwrap();
        third.await.unwrap();
    })
    .await
    .unwrap();
    let names: std::collections::HashSet<_> = mock.rules.lock().unwrap()["same-bucket"]
        .iter()
        .map(|value| value["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        names,
        ["first".into(), "second".into(), "third".into()]
            .into_iter()
            .collect()
    );
}
#[tokio::test]
async fn notifications_r8_different_buckets_do_not_block() {
    let mock = Arc::new(RaceMock::default());
    mock.hold_first
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let client = race_client(mock.clone()).await;
    let first_client = client.clone();
    let first = tokio::spawn(async move {
        first_client
            .buckets()
            .update_rules(&BucketId::new("slow").unwrap(), |rules| {
                rules.push(rule("slow-rule"));
                Ok::<(), &'static str>(())
            })
            .await
            .unwrap();
    });
    mock.entered.notified().await;
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        client
            .buckets()
            .update_rules(&BucketId::new("fast").unwrap(), |rules| {
                rules.push(rule("fast-rule"));
                Ok::<(), &'static str>(())
            }),
    )
    .await
    .unwrap()
    .unwrap();
    mock.release.notify_one();
    first.await.unwrap();
    assert_eq!(mock.rules.lock().unwrap()["fast"][0]["name"], "fast-rule");
}
#[tokio::test]
async fn notifications_callback_error_aborts_before_write() {
    let mock = Arc::new(RaceMock::default());
    let client = race_client(mock.clone()).await;
    let result = client
        .buckets()
        .update_rules(&BucketId::new("bucket").unwrap(), |_rules| {
            Err::<(), _>("refuse update")
        })
        .await;
    assert!(matches!(
        result,
        Err(b2_sdk::buckets::notifications::NotificationUpdateError::Callback("refuse update"))
    ));
    assert_eq!(
        result.unwrap_err().to_string(),
        "notification update callback failed: refuse update"
    );
    assert!(mock.rules.lock().unwrap().is_empty());
}

#[tokio::test]
async fn notifications_cancelled_update_releases_bucket_lock() {
    let mock = Arc::new(RaceMock::default());
    mock.hold_first
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let client = race_client(mock.clone()).await;
    let first_client = client.clone();
    let first = tokio::spawn(async move {
        first_client
            .buckets()
            .update_rules(&BucketId::new("cancel").unwrap(), |rules| {
                rules.push(rule("aborted"));
                Ok::<(), &'static str>(())
            })
            .await
    });
    mock.entered.notified().await;
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        client
            .buckets()
            .update_rules(&BucketId::new("cancel").unwrap(), |rules| {
                rules.push(rule("completed"));
                Ok::<(), &'static str>(())
            }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].name, "completed");
}

#[tokio::test(start_paused = true)]
async fn notification_get_retries_500_as_idempotent() {
    let (client, mock) = setup().await;
    mock.responses.lock().unwrap().extend([
        (500, json!({"code":"internal_error","message":"retry"})),
        (200, json!({"eventNotificationRules":[]})),
    ]);
    assert!(
        client
            .buckets()
            .notification_rules(&BucketId::new("bucket").unwrap())
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(mock.calls.lock().unwrap().len(), 2);
}

#[test]
fn webhook_unknown_fields_survive_and_are_not_debugged() {
    let raw = json!({"name":"web","eventTypes":[],"isEnabled":true,"objectNamePrefix":"","targetConfiguration":{"targetType":"webhook","url":"https://example.invalid","futureSecret":"future-target-canary","customHeaders":[{"name":"X-Test","value":"header-canary","futureHeader":"header-extra-canary"}]}});
    let rule: NotificationRule = serde_json::from_value(raw.clone()).unwrap();
    let encoded = serde_json::to_value(&rule).unwrap();
    assert_eq!(encoded, raw);
    let debug = format!("{rule:?}");
    for canary in [
        "future-target-canary",
        "header-canary",
        "header-extra-canary",
    ] {
        assert!(!debug.contains(canary));
    }
}

#[tokio::test]
async fn notification_read_preserves_error_status_and_rejects_malformed_success() {
    use b2_sdk::buckets::notifications::NotificationUpdateError;
    use std::error::Error as _;
    let (client, mock) = setup().await;
    let bucket = BucketId::new("bucket").unwrap();
    mock.responses.lock().unwrap().extend([
        (
            403,
            json!({"code":"access_denied","message":"Authorization: Bearer synthetic-token"}),
        ),
        (
            200,
            json!({"eventNotificationRules":{"name":"expected an array"}}),
        ),
    ]);
    let error = client
        .buckets()
        .update_rules(&bucket, |_| Ok::<_, std::io::Error>(()))
        .await
        .unwrap_err();
    assert!(matches!(error, NotificationUpdateError::Sdk(ref e) if e.status() == Some(403)));
    assert!(!error.to_string().contains("synthetic-token"));
    let cause = error
        .source()
        .unwrap()
        .downcast_ref::<b2_sdk::Error>()
        .unwrap();
    assert_eq!(cause.status(), Some(403));

    let error = client
        .buckets()
        .notification_rules(&bucket)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    assert_eq!(mock.calls.lock().unwrap().len(), 2);
}

#[test]
fn notification_targets_preserve_future_values_and_typed_settings() {
    use b2_sdk::buckets::notifications::UnknownTarget;
    let future = UnknownTarget::new("future-target");
    assert_eq!(future.raw()["targetType"], "future-target");
    let future: NotificationTarget = serde_json::from_value(json!({
        "targetType":"future-target", "providerSetting":"synthetic-private-data"
    }))
    .unwrap();
    let debug = format!("{future:?}");
    assert!(debug.contains("[REDACTED]"), "{debug}");
    assert!(!debug.contains("synthetic-private-data"));
    let NotificationTarget::Other(target) = &future else {
        panic!("expected an unknown target");
    };
    let debug = format!("{target:?}");
    assert!(debug.contains("[REDACTED]"), "{debug}");
    assert!(!debug.contains("synthetic-private-data"));
    assert_eq!(
        serde_json::to_value(future).unwrap()["providerSetting"],
        "synthetic-private-data"
    );
    assert!(
        serde_json::from_value::<NotificationTarget>(json!({"url":"https://example.invalid"}))
            .unwrap_err()
            .to_string()
            .contains("missing targetType")
    );

    let webhook = WebhookTarget::new("https://example.invalid/hook")
        .with_custom_headers(vec![CustomHeader::new("X-Test", "header-value")])
        .with_signing_secret("0123456789abcdef0123456789abcdef")
        .with_max_events_per_batch(4);
    assert_eq!(webhook.url(), "https://example.invalid/hook");
    let [only] = webhook.custom_headers().unwrap() else {
        panic!("expected one header")
    };
    assert_eq!(only.name(), "X-Test");
    assert_eq!(only.value().expose(), "header-value");
    assert_eq!(
        webhook.signing_secret().unwrap().expose(),
        "0123456789abcdef0123456789abcdef"
    );
    assert_eq!(webhook.max_events_per_batch(), Some(4));
}

#[tokio::test]
async fn notification_update_rejects_malformed_success_result() {
    let (client, mock) = setup().await;
    mock.responses
        .lock()
        .unwrap()
        .push_back((200, json!({"eventNotificationRules":null})));
    let error = client
        .buckets()
        .set_notification_rules(&BucketId::new("bucket").unwrap(), vec![rule("alerts")])
        .await
        .unwrap_err();
    assert_eq!(error.kind(), b2_sdk::ErrorKind::Serialization);
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].2["eventNotificationRules"][0]["name"], "alerts");
}
