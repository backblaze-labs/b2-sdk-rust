#[test]
fn copy_options_debug_redacts_legacy_key_labels() {
    use super::SseCustomerKey;
    use crate::files::copy::CopyOptions;
    for value in [
        CopyOptions::default().with_source_sse(
            SseCustomerKey::new([0x41; 32]),
            Some("copy-label-canary".into()),
        ),
        CopyOptions::default().with_destination_sse(
            SseCustomerKey::new([0x41; 32]),
            Some("copy-label-canary".into()),
        ),
    ] {
        for output in [format!("{value:?}"), format!("{value:#?}")] {
            assert!(!output.contains("copy-label-canary"));
            assert!(output.contains("[REDACTED]"));
        }
    }
}

#[test]
fn copy_options_debug_preserves_legacy_key_id_presence() {
    use super::SseCustomerKey;
    use crate::files::copy::CopyOptions;
    let key = SseCustomerKey::new([0x41; 32]);
    let absent = format!(
        "{:?}",
        CopyOptions::default().with_source_sse(key.clone(), None)
    );
    let present = format!(
        "{:?}",
        CopyOptions::default().with_source_sse(key, Some("private-label".into()))
    );

    assert!(absent.contains("id: None"));
    assert!(present.contains("Some(\"[REDACTED]\")"));
    assert!(!present.contains("private-label"));
}
