use b2_sdk::files::copy::CopyMetadata;
fn main() {
    let _ = CopyMetadata::Copy { content_type: "text/plain".into() };
}
