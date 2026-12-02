use b2_sdk::types::upload::UploadUrlResponse;
fn serialize(value: &UploadUrlResponse) {
    let _ = serde_json::to_string(value);
}
fn main() {}
