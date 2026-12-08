use super::*;
#[test]
fn customer_key_and_id_debug_redact() {
    let id = KeyId::new("key-label-canary").unwrap();
    let key = SseCustomerKey::new([0x41; 32])
        .with_key_id(id.clone())
        .unwrap();
    for output in [
        format!("{id:?}"),
        format!("{id:#?}"),
        format!("{key:?}"),
        format!("{key:#?}"),
    ] {
        assert!(!output.contains("key-label-canary"), "key label leaked");
        assert!(!output.contains("QUFBQUFB"), "key bytes leaked");
        assert!(output.contains("[REDACTED]"));
    }
}
