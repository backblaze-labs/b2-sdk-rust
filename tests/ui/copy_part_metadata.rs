use b2_sdk::files::copy::{CopyMetadata, CopyPartOptions};
fn main() {
    let _ = CopyPartOptions::default().with_metadata(CopyMetadata::Copy);
}
