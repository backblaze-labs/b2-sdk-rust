use b2_sdk::ClientOptions;
use b2_sdk::files::delete::BypassGovernance;
fn main() {
    let _ = ClientOptions::new().with_bypass_governance(BypassGovernance);
}
