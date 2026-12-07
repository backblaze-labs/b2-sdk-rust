//! Shared lazy page buffering; endpoint adapters own cursor and request semantics.
use crate::error::Error;
use std::collections::VecDeque;
use std::future::Future;

const MAX_PAGES: usize = 10_000;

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
    let state = (Some(initial), VecDeque::new(), false, MAX_PAGES, fetch);
    futures_util::stream::try_unfold(
        state,
        |(mut source, mut entries, mut done, mut pages_left, mut fetch)| async move {
            loop {
                if let Some(entry) = entries.pop_front() {
                    return Ok(Some((entry, (source, entries, done, pages_left, fetch))));
                }
                if done {
                    return Ok(None);
                }
                if pages_left == 0 {
                    return Err(Error::serialization("listing page limit exceeded"));
                }
                pages_left -= 1;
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn endlessly_advancing_empty_pages_hit_the_page_limit() {
        let pages = AtomicUsize::new(0);
        let stream = paginate(0_usize, |cursor| {
            pages.fetch_add(1, Ordering::Relaxed);
            // Give the unfixed paginator a terminal page so the regression fails promptly.
            std::future::ready(Ok((cursor + 1, VecDeque::<()>::new(), cursor == 10_000)))
        });
        pin_mut!(stream);
        let error = stream
            .next()
            .await
            .expect("advancing cursors must hit the page limit")
            .unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Serialization);
        assert!(error.to_string().contains("page limit"));
        assert!(stream.next().await.is_none());
        assert_eq!(pages.load(Ordering::Relaxed), 10_000);
    }

    #[tokio::test]
    async fn terminal_page_at_the_limit_yields_its_entries() {
        let stream = paginate(1, |page| {
            let terminal = page == MAX_PAGES;
            let entries = if terminal {
                VecDeque::from([page])
            } else {
                VecDeque::new()
            };
            std::future::ready(Ok((page + 1, entries, terminal)))
        });
        pin_mut!(stream);
        assert_eq!(stream.next().await.unwrap().unwrap(), MAX_PAGES);
        assert!(stream.next().await.is_none());
    }
}
