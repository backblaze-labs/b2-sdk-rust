use b2_sdk::{Client, types::{BucketId, BucketName}};
use std::time::Duration;
fn issue(client: &Client, id: &BucketId, name: &BucketName) {
    let _ = client.urls().auth_url(id, name, "file", Duration::from_secs(60), None);
}
fn main() {}
