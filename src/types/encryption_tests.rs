use super::*;
use serde_json::{Value, json};

#[derive(Debug, Deserialize, Serialize)]
struct ReadableDefault(
    #[serde(
        deserialize_with = "deserialize_bucket_default",
        serialize_with = "serialize_bucket_default"
    )]
    Option<Encryption>,
);

#[test]
fn wire_encryption_requires_algorithms_and_preserves_future_modes() {
    for (wire, expected) in [
        (
            json!({"mode": "SSE-B2", "algorithm": "AES256"}),
            Encryption::SseB2(EncryptionAlgorithm::Aes256),
        ),
        (
            json!({"mode": "SSE-C", "algorithm": "AES256"}),
            Encryption::SseC(EncryptionAlgorithm::Aes256),
        ),
        (
            json!({"mode": "future", "algorithm": null}),
            Encryption::Unknown("future".into()),
        ),
        (json!({"mode": "none", "algorithm": null}), Encryption::None),
    ] {
        assert_eq!(
            serde_json::from_value::<Encryption>(wire.clone()).unwrap(),
            expected
        );
        assert_eq!(serde_json::to_value(expected).unwrap(), wire);
    }
    for missing_algorithm in ["SSE-B2", "SSE-C"] {
        let error =
            serde_json::from_value::<Encryption>(json!({"mode": missing_algorithm})).unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("missing {missing_algorithm} algorithm"))
        );
    }
}

#[test]
fn bucket_default_distinguishes_read_authority_from_the_encryption_value() {
    let enabled = json!({"mode": "SSE-B2", "algorithm": "AES256"});
    for absent in [
        Value::Null,
        json!({"mode": "none"}),
        json!({"isClientAuthorizedToRead": true}),
        json!({"isClientAuthorizedToRead": false, "value": enabled}),
    ] {
        assert!(
            serde_json::from_value::<ReadableDefault>(absent)
                .unwrap()
                .0
                .is_none()
        );
    }
    let envelope = json!({"isClientAuthorizedToRead": true, "value": enabled});
    for shape in [envelope.clone(), enabled] {
        let value: ReadableDefault = serde_json::from_value(shape).unwrap();
        assert_eq!(
            value.0,
            Some(Encryption::SseB2(EncryptionAlgorithm::Aes256))
        );
        assert_eq!(serde_json::to_value(value).unwrap(), envelope);
    }
}

#[test]
fn only_sse_b2_aes256_is_a_writable_bucket_default() {
    let policy =
        DefaultServerSideEncryption::try_from(Encryption::SseB2(EncryptionAlgorithm::Aes256))
            .unwrap();
    assert_eq!(
        serde_json::to_value(policy).unwrap(),
        json!({"mode": "SSE-B2", "algorithm": "AES256"})
    );
    for value in [
        Encryption::None,
        Encryption::SseC(EncryptionAlgorithm::Aes256),
    ] {
        let error = DefaultServerSideEncryption::try_from(value).unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::InvalidConfig);
    }
}
