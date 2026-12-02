use b2_sdk::buckets::cors::{CorsOperation, CorsRule};
fn main() {
    let _ = CorsRule::new("web", vec!["https".into()], vec![CorsOperation::DownloadByName], -1);
}
