#![cfg(feature = "unstable-data-plane")]
use b2_sdk::notifications::{WebhookError, WebhookSecret, verify_signature};

#[test]
fn verify_known_answer() {
    let secret = WebhookSecret::new(vec![0x0b; 20]);
    let header = "v1=b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7";
    assert_eq!(verify_signature(b"Hi There", header, &secret), Ok(()));
}

#[test]
fn verify_rejects_wrong_version_even_with_a_valid_digest() {
    let secret = WebhookSecret::new(vec![0x0b; 20]);
    let header = "v2=b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7";
    assert_eq!(
        verify_signature(b"Hi There", header, &secret),
        Err(WebhookError::InvalidSignature)
    );
}

#[test]
fn webhook_diagnostics_keep_the_error_message_and_redact_the_key() {
    let secret = WebhookSecret::new(b"webhook-test-key".to_vec());
    let diagnostic = format!("{secret:?}");
    assert!(diagnostic.contains("WebhookSecret"));
    assert!(diagnostic.contains("[REDACTED]"));
    assert!(!diagnostic.contains("webhook-test-key"));
    for (error, message) in [
        (WebhookError::InvalidSignature, "invalid webhook signature"),
        (WebhookError::EmptySecret, "empty webhook secret"),
        (WebhookError::BodyTooLarge, "webhook body too large"),
        (WebhookError::InvalidPayload, "invalid webhook payload"),
    ] {
        assert_eq!(error.to_string(), message);
    }
}
#[test]
fn verify_rejects_malformed_header() {
    let secret = WebhookSecret::new(b"secret".to_vec());
    for value in [
        "",
        "V1=",
        "v2=abc",
        "v1=",
        "v1=0",
        "v1=gggggggggggggggggggggggggggggggggggggggggggggggggggggggggggg",
        " v1=0000000000000000000000000000000000000000000000000000000000000000",
        "v1=0000000000000000000000000000000000000000000000000000000000000000 ",
        "v1=0000000000000000000000000000000000000000000000000000000000000000,v1=0000000000000000000000000000000000000000000000000000000000000000",
    ] {
        assert_eq!(
            verify_signature(b"payload", value, &secret),
            Err(WebhookError::InvalidSignature)
        );
    }
}
#[test]
fn verify_accepts_uppercase_hex() {
    let secret = WebhookSecret::new(vec![0x0b; 20]);
    let header = "v1=B0344C61D8DB38535CA8AFCEAF0BF12B881DC200C9833DA726E9376C2E32CFF7";
    assert_eq!(verify_signature(b"Hi There", header, &secret), Ok(()));
}

use b2_sdk::notifications::{EventType, MAX_WEBHOOK_BODY_SIZE, parse_events, verify_and_parse};
#[test]
fn verify_rejects_mismatch_and_wrong_secret() {
    let secret = WebhookSecret::new(vec![0x0b; 20]);
    let wrong = WebhookSecret::new(vec![0x0c; 20]);
    let header = "v1=b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7";
    assert_eq!(
        verify_signature(b"Hi TherE", header, &secret),
        Err(WebhookError::InvalidSignature)
    );
    assert_eq!(
        verify_signature(b"Hi There", header, &wrong),
        Err(WebhookError::InvalidSignature)
    );
}
#[test]
fn empty_secret_rejected() {
    let secret = WebhookSecret::new(vec![]);
    assert_eq!(
        verify_signature(b"{}", "bad", &secret),
        Err(WebhookError::EmptySecret)
    );
    assert_eq!(
        verify_and_parse(b"{}", "bad", &secret),
        Err(WebhookError::EmptySecret)
    );
}
#[test]
fn body_limit_boundary_and_order() {
    let mut body = b"{\"events\":[],\"padding\":\"".to_vec();
    body.resize(MAX_WEBHOOK_BODY_SIZE - 2, b'a');
    body.extend_from_slice(b"\"}");
    assert_eq!(body.len(), MAX_WEBHOOK_BODY_SIZE);
    assert!(parse_events(&body).unwrap().is_empty());
    assert_eq!(
        verify_signature(
            &body,
            "v1=cc1e9e2ae004488b0ea27966b50a06f4aebd7213e70ff916ba0249d44c45d68b",
            &WebhookSecret::new(b"secret".to_vec())
        ),
        Ok(())
    );
    assert_eq!(
        verify_signature(&body, "bad", &WebhookSecret::new(vec![])),
        Err(WebhookError::EmptySecret)
    );
    body.push(b' ');
    assert_eq!(parse_events(&body), Err(WebhookError::BodyTooLarge));
    assert_eq!(
        verify_signature(&body, "bad", &WebhookSecret::new(vec![])),
        Err(WebhookError::BodyTooLarge)
    );
}
#[test]
fn parse_not_attempted_on_bad_signature() {
    assert_eq!(
        verify_and_parse(
            b"not json",
            "v1=0000000000000000000000000000000000000000000000000000000000000000",
            &WebhookSecret::new(b"secret".to_vec())
        ),
        Err(WebhookError::InvalidSignature)
    );
}
#[test]
fn parse_batch_partial_events_and_unknown_type() {
    let payload = br#"{"events":[{"eventId":"first","eventType":"b2:ObjectCreated:Upload","objectSize":4,"future":"ignored"},{"eventId":"second","eventType":"future:event"}]}"#;
    let events = parse_events(payload).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].event_id, "first");
    assert_eq!(events[0].object_size, Some(4));
    assert_eq!(events[1].event_id, "second");
    assert_eq!(events[1].object_size, None);
    assert!(matches!(&events[1].event_type, EventType::Unknown(value) if value == "future:event"));
    assert_eq!(events[1].event_timestamp, 0);
}
#[test]
fn parse_rejects_missing_or_null_events_and_bad_types() {
    for payload in [
        "",
        "{}",
        "{\"events\":null}",
        "{\"events\":{}}",
        "[]",
        "{\"events\":[]}",
        "{\"events\":[{\"eventTimestamp\":\"bad\"}]}",
        "{\"events\":[{\"objectSize\":\"bad\"}]}",
        "{\"events\":[{\"objectSize\":9223372036854775808}]}",
    ] {
        if payload == "{\"events\":[]}" {
            assert!(parse_events(payload.as_bytes()).unwrap().is_empty());
        } else {
            assert_eq!(
                parse_events(payload.as_bytes()),
                Err(WebhookError::InvalidPayload)
            );
        }
    }
    assert_eq!(
        parse_events(b"{\"events\":[]} trailing"),
        Err(WebhookError::InvalidPayload)
    );
}

#[test]
fn parse_verbatim_fixture() {
    // Same payload as the B2 Java SDK's B2EventNotificationTest fixture.
    let events = parse_events(include_bytes!("fixtures/v4/event_notification.json")).unwrap();
    let event = &events[0];
    assert_eq!(
        (&*event.account_id, &*event.bucket_id, &*event.bucket_name),
        ("e85c6a500333", "aea8c5bc362ae55070130333", "mySampleBucket")
    );
    assert_eq!(
        (&*event.event_id, event.event_timestamp, event.event_version),
        ("eventId", 1684793309123, 1)
    );
    assert!(matches!(event.event_type, EventType::ObjectCreatedUpload));
    assert_eq!(
        (&*event.matched_rule_name, &*event.object_name),
        ("mySampleRule1", "objectName.txt")
    );
    assert_eq!(event.object_size, Some(10495842));
    assert_eq!(
        event.object_version_id.as_deref(),
        Some(
            "4_zaea8c5bc362ae55070130333_f117c7bd5d6c6597c_d20230521_m235957_c001_v0001044_t0052_u01684713597235"
        )
    );
}

#[test]
fn parse_error_and_secret_debug_are_redacted() {
    let secret = WebhookSecret::new(b"webhook-secret-canary".to_vec());
    assert!(!format!("{secret:?}").contains("webhook-secret-canary"));
    let error = parse_events(b"not-json-body-canary").unwrap_err();
    assert_eq!(error, WebhookError::InvalidPayload);
    assert!(!format!("{error} {error:?}").contains("not-json-body-canary"));
    assert!(!format!("{error} {error:?}").contains("webhook-secret-canary"));
}
#[test]
fn webhook_types_send_sync() {
    fn both<T: Send + Sync>() {}
    both::<WebhookSecret>();
    both::<WebhookError>();
    both::<b2_sdk::notifications::Event>();
}

#[test]
fn verify_rejects_reserialized_json() {
    let secret = WebhookSecret::new(b"secret".to_vec());
    let header = "v1=a642b59553c93e227ec0f2f38910fbf71231a2197c00899833c00478cec86f34";
    assert_eq!(
        verify_signature(br#"{"events":[]}"#, header, &secret),
        Ok(())
    );
    assert_eq!(
        verify_signature(br#"{ "events": [] }"#, header, &secret),
        Err(WebhookError::InvalidSignature)
    );
}
#[test]
fn verify_and_parse_returns_authenticated_events() {
    let secret = WebhookSecret::new(b"secret".to_vec());
    let header = "v1=a642b59553c93e227ec0f2f38910fbf71231a2197c00899833c00478cec86f34";
    assert!(
        verify_and_parse(br#"{"events":[]}"#, header, &secret)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn verify_uses_constant_time_compare() {
    let source = include_str!("../src/notifications.rs");
    let start = source.find("pub fn verify_signature(").unwrap();
    let end = source[start..].find("pub fn parse_events(").unwrap() + start;
    let verification = &source[start..end];
    assert!(
        verification.contains("verify_slice(&signature)"),
        "verification must use the HMAC crate's constant-time verifier"
    );
    assert!(!verification.contains("finalize().into_bytes()"));
}

#[test]
fn delete_and_hide_events_keep_documented_sizes() {
    let body = br#"{"events":[{"eventType":"b2:ObjectDeleted:Delete","objectSize":17},{"eventType":"b2:HideMarkerCreated:Hide","objectSize":0}]}"#;
    let events = parse_events(body).unwrap();
    assert!(matches!(
        events[0].event_type,
        EventType::ObjectDeletedDelete
    ));
    assert_eq!(events[0].object_size, Some(17));
    assert!(matches!(
        events[1].event_type,
        EventType::HideMarkerCreatedHide
    ));
    assert_eq!(events[1].object_size, Some(0));
}
#[test]
fn webhook_canary_no_leak() {
    let secret = WebhookSecret::new(b"key-canary-sensitive".to_vec());
    let header = "v1=0000000000000000000000000000000000000000000000000000000000000000";
    let error = verify_and_parse(b"body-canary-sensitive", header, &secret).unwrap_err();
    let rendered = format!("{error:?} {error} {secret:?}");
    for canary in ["key-canary-sensitive", "body-canary-sensitive", header] {
        assert!(!rendered.contains(canary));
    }
}

#[test]
fn parse_rejects_non_object_event_entries() {
    for body in [
        br#"{"events":[[]]}"#.as_slice(),
        br#"[[{}]]"#,
        br#"{"events":[null]}"#,
        br#"{"events":["wrong"]}"#,
    ] {
        assert_eq!(parse_events(body), Err(WebhookError::InvalidPayload));
    }
}

#[test]
fn event_types_round_trip_known_and_future_wire_names() {
    for name in [
        "b2:ObjectCreated:Upload",
        "b2:ObjectDeleted:Delete",
        "b2:HideMarkerCreated:Hide",
        "b2:future",
    ] {
        let input = serde_json::json!({"events":[{"eventType":name,"eventId":"message-id"}]});
        let events = b2_sdk::notifications::parse_events(input.to_string().as_bytes()).unwrap();
        let event = &events[0];
        assert_eq!(event.event_id, "message-id");
        assert_eq!(event.event_type.as_str(), name);
        assert_eq!(serde_json::to_value(event).unwrap()["eventType"], name);
    }
}
