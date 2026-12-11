use b2_sdk::encryption::SseCustomerKey;
use b2_sdk::ClientOptions;
fn main() {
    let _ = ClientOptions::new().with_sse_customer_key(SseCustomerKey::new([0; 32]));
}
