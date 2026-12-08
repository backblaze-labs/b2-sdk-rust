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
#[path = "listing_tests.rs"]
mod tests;
