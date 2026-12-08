use super::*;

#[test]
fn upload_url_debug_keeps_bucket_and_host_without_exposing_tokens() {
    let reply: UploadUrlResponse = serde_json::from_value(serde_json::json!({
        "bucketId": "test-bucket",
        "uploadUrl": "https://upload.example.invalid/?Authorization=url-credential-canary",
        "authorizationToken": "upload-credential-canary",
    }))
    .unwrap();
    let debug = format!("{reply:?}");
    assert!(debug.contains("test-bucket"));
    assert!(debug.contains("upload.example.invalid"));
    assert!(debug.contains("[REDACTED]"));
    assert!(!debug.contains("url-credential-canary"));
    assert!(!debug.contains("upload-credential-canary"));
}
