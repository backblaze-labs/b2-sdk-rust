//! Shared lazy page buffering; endpoint adapters own cursor and request semantics.
use crate::error::Error;
use std::collections::VecDeque;
use std::future::Future;

/// A returned continuation cursor must differ from the cursor used for this page.
pub(crate) fn cursor_did_not_advance(requested: Option<&str>, next: Option<&str>) -> bool {
    next.is_some() && requested == next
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

    #[tokio::test]
    async fn response_bounds_listing_yields_more_than_ten_thousand_pages() {
        const PAGES: usize = 10_001;
        let stream = paginate(1, |page| {
            std::future::ready(Ok((page + 1, VecDeque::from([page]), page == PAGES)))
        });
        pin_mut!(stream);
        for page in 1..=PAGES {
            assert_eq!(stream.next().await.unwrap().unwrap(), page);
        }
        assert!(stream.next().await.is_none());
    }
}
