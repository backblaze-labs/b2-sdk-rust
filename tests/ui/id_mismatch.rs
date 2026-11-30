use b2_sdk::types::{BucketId, BucketName, FileId};

fn takes_bucket_id(_: BucketId) {}

fn main() {
    takes_bucket_id(FileId::new("f").unwrap());
    takes_bucket_id(BucketName::new("b").unwrap());
    takes_bucket_id("b");
}
