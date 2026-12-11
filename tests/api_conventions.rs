#![cfg(feature = "unstable-data-plane")]
use b2_sdk::auth::SessionStoreError;
use b2_sdk::notifications::WebhookError;
use b2_sdk::types::{BucketId, BucketName, Sha1Digest};
use b2_sdk::{Error, ErrorKind};
use std::error::Error as _;

#[test]
fn foundation_errors_use_root_classification() {
    let errors: [(Error, ErrorKind); 4] = [
        (BucketId::new("").unwrap_err(), ErrorKind::InvalidConfig),
        (BucketName::new("").unwrap_err(), ErrorKind::InvalidConfig),
        (
            b2_sdk::codec::encode_file_name("").unwrap_err(),
            ErrorKind::InvalidConfig,
        ),
        (
            Sha1Digest::from_hex("bad").unwrap_err(),
            ErrorKind::Serialization,
        ),
    ];
    for (error, kind) in errors {
        assert_eq!(error.kind(), kind);
    }
}

#[test]
fn webhook_conversion_preserves_classification_and_source() {
    for original in [
        WebhookError::InvalidSignature,
        WebhookError::EmptySecret,
        WebhookError::BodyTooLarge,
        WebhookError::InvalidPayload,
    ] {
        let error: Error = original.into();
        let expected = if original == WebhookError::EmptySecret {
            ErrorKind::InvalidConfig
        } else {
            ErrorKind::Serialization
        };
        assert_eq!(error.kind(), expected);
        assert_eq!(
            error.source().unwrap().downcast_ref::<WebhookError>(),
            Some(&original)
        );
    }
}

#[test]
fn session_conversion_preserves_classification_and_source() {
    for original in [
        SessionStoreError::Invalid("private-cache-detail".into()),
        SessionStoreError::Io(std::io::Error::other("private-io-detail")),
    ] {
        let error: Error = original.into();
        assert_eq!(error.kind(), ErrorKind::SessionStore);
        let source = error
            .source()
            .unwrap()
            .downcast_ref::<SessionStoreError>()
            .unwrap();
        match source {
            SessionStoreError::Invalid(detail) => assert_eq!(detail, "private-cache-detail"),
            SessionStoreError::Io(io) => assert_eq!(io.to_string(), "private-io-detail"),
            _ => panic!("unexpected store error"),
        }
        assert!(!format!("{error} {error:?}").contains("private-"));
    }
}

#[test]
fn webhook_accessors_follow_field_names() {
    use b2_sdk::buckets::notifications::{CustomHeader, WebhookTarget};
    let target = WebhookTarget::new("https://example.com/events")
        .with_custom_headers(vec![CustomHeader::new("X-App", "value")])
        .with_signing_secret("secret")
        .with_max_events_per_batch(10);
    assert_eq!(target.custom_headers().unwrap()[0].name(), "X-App");
    assert_eq!(target.signing_secret().unwrap().expose(), "secret");
    assert_eq!(target.max_events_per_batch(), Some(10));
}
