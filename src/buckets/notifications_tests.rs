use super::{LockLease, locks};
use std::sync::Arc;

#[test]
fn lock_eviction_waits_for_all_leases() {
    let first = LockLease::acquire("eviction-regression-test");
    let waiting = LockLease::acquire("eviction-regression-test");
    drop(first);
    let third = LockLease::acquire("eviction-regression-test");
    assert!(Arc::ptr_eq(&waiting.lock, &third.lock));
    drop(waiting);
    drop(third);
    assert!(
        !locks()
            .lock()
            .unwrap()
            .contains_key("eviction-regression-test")
    );
}
