use b2_sdk::types::{BucketId, BucketName, bucket::BucketRef};
fn main() {
    let _ = BucketRef { id: BucketId::new("a").unwrap(), name: BucketName::new("b").unwrap() };
}
