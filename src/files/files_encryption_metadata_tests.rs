use super::EncryptionMetadata;

#[test]
fn fingerprint_is_retained_privately_and_redacted() {
    let metadata: EncryptionMetadata = serde_json::from_str(
        r#"{"mode":"SSE-C","algorithm":"AES256","customerKeyMd5":"md5-value"}"#,
    )
    .unwrap();
    assert_eq!(
        metadata.customer_key_md5.as_ref().unwrap().expose(),
        "md5-value"
    );
    assert!(!format!("{metadata:?}").contains("md5-value"));
}
