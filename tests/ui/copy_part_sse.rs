use b2_sdk::encryption::SseCustomerKey;
use b2_sdk::files::copy::CopyPartOptions;
fn main() {
    let _ = CopyPartOptions::default().source_sse(SseCustomerKey::new([0; 32]), None);
}
