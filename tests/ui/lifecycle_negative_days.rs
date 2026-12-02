use b2_sdk::buckets::lifecycle::LifecycleRule;
fn main() {
    let _ = LifecycleRule::new("logs/").days_from_hiding_to_deleting(Some(-1));
}
