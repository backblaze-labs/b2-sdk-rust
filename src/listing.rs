//! Shared lazy page buffering; endpoint adapters own cursor and request semantics.
use crate::error::Error;
use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::hash::Hash;

/// Reject any continuation already seen, retaining one cursor per page.
pub(crate) fn check_cursor<C: Eq + Hash>(
    seen: &mut HashSet<C>,
    next: Option<C>,
    message: &'static str,
) -> Result<(), Error> {
    if next.is_some_and(|cursor| !seen.insert(cursor)) {
        return Err(Error::serialization(message));
    }
    Ok(())
}

pub(crate) fn paginate<S, T, F, Fut>(
    initial: S,
    fetch: F,
) -> impl futures_util::Stream<Item = Result<T, Error>> + Send
where
    S: Send,
    T: Send,
    F: FnMut(S) -> Fut + Send,
    Fut: Future<Output = Result<(S, VecDeque<T>, bool), Error>> + Send,
{
    let state = (Some(initial), VecDeque::new(), false, fetch);
    futures_util::stream::try_unfold(
        state,
        |(mut source, mut entries, mut done, mut fetch)| async move {
            loop {
                if let Some(entry) = entries.pop_front() {
                    return Ok(Some((entry, (source, entries, done, fetch))));
                }
                if done {
                    return Ok(None);
                }
                let (next, page, terminal) =
                    fetch(source.take().expect("pagination state is present")).await?;
                source = Some(next);
                entries = page;
                done = terminal;
            }
        },
    )
}

#[cfg(test)]
mod tests {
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
}
