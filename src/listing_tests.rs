use super::*;
use futures_util::{StreamExt, pin_mut};

#[test]
fn continuation_cursor_rejects_a_cycle_across_distinct_pages() {
    let mut seen = HashSet::new();
    check_cursor(&mut seen, Some("first"), "repeated cursor").unwrap();
    check_cursor(&mut seen, Some("second"), "repeated cursor").unwrap();
    let error = check_cursor(&mut seen, Some("first"), "repeated cursor").unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::Serialization);
    assert!(error.to_string().contains("repeated cursor"));
    assert_eq!(seen.len(), 2);
}

#[tokio::test]
async fn response_bounds_listing_yields_more_than_ten_thousand_pages() {
    const PAGES: usize = 10_001;
    let stream = paginate((1, HashSet::new()), |(page, mut seen)| {
        let next = (page < PAGES).then(|| page.to_string());
        let result = check_cursor(&mut seen, next, "cursor did not advance")
            .map(|()| ((page + 1, seen), VecDeque::from([page]), page == PAGES));
        std::future::ready(result)
    });
    pin_mut!(stream);
    for page in 1..=PAGES {
        assert_eq!(stream.next().await.unwrap().unwrap(), page);
    }
    assert!(stream.next().await.is_none());
}
