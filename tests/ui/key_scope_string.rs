use b2_sdk::keys::CreateKeyOptions;
fn main() {
    let _ = CreateKeyOptions::builder(vec![]).bucket_ids(vec!["bucket-id"]);
}
