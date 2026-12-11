#[test]
fn metadata_containers_debug_redact_key_labels() {
    use crate::files::{copy::CopyMetadata, upload::UploadOptions};
    let options = UploadOptions::default().with_file_info("sse_c_key_id", "metadata-label-canary");
    let copy = CopyMetadata::Replace {
        content_type: "application/octet-stream".into(),
        info: [("sse_c_key_id".into(), "metadata-label-canary".into())].into(),
    };
    let mut version: crate::types::file::FileVersion =
        serde_json::from_str(include_str!("../tests/fixtures/v4/upload_file.json")).unwrap();
    version
        .file_info
        .insert("sse_c_key_id".into(), "metadata-label-canary".into());
    for output in [
        format!("{options:?}"),
        format!("{options:#?}"),
        format!("{copy:?}"),
        format!("{copy:#?}"),
        format!("{version:?}"),
        format!("{version:#?}"),
    ] {
        assert!(!output.contains("metadata-label-canary"));
        assert!(output.contains("[REDACTED]"));
    }
}
