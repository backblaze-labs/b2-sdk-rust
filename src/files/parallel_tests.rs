use super::{chunk_count, chunk_range};
use proptest::prelude::*;

proptest! {
    #[test]
    fn chunk_ranges_cover_length_exactly(total in 0u64..5000, size in 1u64..300) {
        let count = chunk_count(total, size);
        let mut next = 0;
        for index in 0..count {
            let (start, end) = chunk_range(index, total, size).unwrap();
            prop_assert_eq!(start, next);
            prop_assert!(end >= start);
            prop_assert!(end - start < size);
            next = end + 1;
        }
        prop_assert_eq!(next, total);
        prop_assert_eq!(chunk_range(count, total, size), None);
    }
}

#[test]
fn chunk_planner_handles_integer_boundaries() {
    let total = u64::MAX;
    let size = u64::MAX - 1;
    assert_eq!(chunk_count(total, size), 2);
    assert_eq!(chunk_range(0, total, size), Some((0, u64::MAX - 2)));
    assert_eq!(
        chunk_range(1, total, size),
        Some((u64::MAX - 1, u64::MAX - 1))
    );
    assert_eq!(chunk_range(2, total, size), None);
}
