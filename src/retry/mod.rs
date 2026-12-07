//! The operation-level retry executor (`foundation/errors-retries` R5–R9).
//!
//! The executor wraps a single operation: it runs one attempt, classifies the result through the
//! shared [`crate::error::Error`] accessors, and then returns, sleeps and retries, renews an upload
//! URL, or reconciles a timed-out finish. It owns all its retry state in locals, so many operations
//! retrying at once never share a backoff counter (R10).
//!
//! Auth is **not** handled here: a `401` is left to transport-auth's single-refresh gate in
//! [`crate::client`]. This module adds the transient-failure retry *around* that gate (R3 note).

pub mod clock;
pub mod policy;

pub use clock::{Sleeper, TokioSleeper};
pub use policy::{CallClass, Idempotency, RetryPolicy, idempotency_of};

use crate::error::{Error, ErrorKind};
use policy::{Jitter, honors_retry_after};
use std::future::Future;

/// Whether `err` may be retried given the call's idempotency (R3, R8).
///
/// An idempotent call retries on the full transient set. A non-idempotent call retries only on a
/// pre-transmission transport failure or an explicit 408/429/503 — never a read timeout, 500, 502 or
/// 504, whose outcome is unknown (R8).
fn retryable(err: &Error, idempotency: Idempotency) -> bool {
    match idempotency {
        Idempotency::Idempotent => err.is_retryable(),
        Idempotency::NonIdempotent => {
            matches!(err.kind(), ErrorKind::Transport)
                || matches!(err.status(), Some(408 | 429 | 503))
        }
    }
}

/// The sleep before the next retry after `failed_try`: the server's `Retry-After` (clamped) when it
/// is present on a status that honors it, otherwise jittered exponential backoff (R5, R6).
fn next_sleep(
    policy: &RetryPolicy,
    jitter: &mut Jitter,
    failed_try: u32,
    err: &Error,
) -> std::time::Duration {
    if let (Some(status), Some(retry_after)) = (err.status(), err.retry_after())
        && honors_retry_after(status)
    {
        return policy.retry_after_sleep(retry_after.as_secs());
    }
    policy.jittered(policy.backoff(failed_try), jitter.next_unit())
}

/// Runs an API or transfer operation with transient-failure retries (R3, R5, R6, R8).
///
/// `attempt(n)` runs the `n`-th try (1-based) and returns `Ok` on success or a classified `Err`. The
/// loop stops at the first non-retryable error or when the try budget for `class` is spent.
pub async fn run<T, F, Fut>(
    policy: &RetryPolicy,
    sleeper: &dyn Sleeper,
    class: CallClass,
    idempotency: Idempotency,
    seed: u64,
    mut attempt: F,
) -> Result<T, Error>
where
    F: FnMut(u32) -> Fut,
    Fut: Future<Output = Result<T, Error>>,
{
    let tries = policy.tries(class);
    let mut jitter = Jitter::new(seed);
    let mut n: u32 = 1;
    loop {
        match attempt(n).await {
            Ok(value) => return Ok(value),
            Err(err) => {
                if n >= tries || !retryable(&err, idempotency) {
                    return Err(err);
                }
                let sleep = next_sleep(policy, &mut jitter, n, &err);
                sleeper.sleep(sleep).await;
                n += 1;
            }
        }
    }
}

/// Whether an upload failure warrants a fresh upload URL rather than a sleep-and-reuse (R7).
///
/// A 401 on the upload token, 408, any 5xx, a transport failure or timeout with unknown outcome, or a 400 whose
/// message starts with `more than one upload using auth token` renews the URL. A 429 or a positive
/// `Retry-After` is handled before this (sleep and reuse the same URL).
#[cfg(feature = "unstable-data-plane")]
fn renew_upload_url(err: &Error) -> bool {
    match err.kind() {
        ErrorKind::Transport | ErrorKind::Timeout => true,
        ErrorKind::Api => match err.status() {
            Some(401 | 408) => true,
            Some(s) if (500..=599).contains(&s) => true,
            Some(400) => err
                .message()
                .starts_with("more than one upload using auth token"),
            _ => false,
        },
        _ => false,
    }
}

/// Runs an upload with upload-URL renewal instead of account re-login (R7, R8).
///
/// `fetch_url()` obtains an upload URL (`b2_get_upload_url` / `b2_get_upload_part_url`); it is called
/// once up front and again on each renewal, up to `upload_url_attempts`, and **never**
/// `b2_authorize_account`. `upload(&url, n)` performs the `n`-th upload try against the current URL.
/// A 429 or positive `Retry-After` sleeps and reuses the same URL; a renew-worthy failure fetches a
/// fresh URL after backoff; anything else returns.
#[cfg(feature = "unstable-data-plane")]
pub async fn run_upload<U, T, GF, UF, G, Up>(
    policy: &RetryPolicy,
    sleeper: &dyn Sleeper,
    seed: u64,
    mut fetch_url: G,
    mut upload: Up,
) -> Result<T, Error>
where
    G: FnMut() -> GF,
    GF: Future<Output = Result<U, Error>>,
    Up: FnMut(U, u32) -> UF,
    UF: Future<Output = Result<T, Error>>,
    U: Clone,
{
    let mut jitter = Jitter::new(seed);
    let mut url = fetch_url().await?;
    let mut url_fetches: u32 = 1;
    let mut n: u32 = 1;
    loop {
        match upload(url.clone(), n).await {
            Ok(value) => return Ok(value),
            Err(err) => {
                if n >= policy.transfer_tries {
                    return Err(err);
                }
                // Retry-After / 429 win over renewal: sleep and reuse the same URL (blazer's order).
                let reuse_same_url = matches!(err.status(), Some(429))
                    || (err.retry_after().is_some()
                        && err.status().is_some_and(honors_retry_after));
                if reuse_same_url {
                    let sleep = next_sleep(policy, &mut jitter, n, &err);
                    sleeper.sleep(sleep).await;
                    n += 1;
                    continue;
                }
                // Whole-file replay after an unknown outcome is deliberately at-least-once;
                // see `FilesClient::upload` for duplicate-version cleanup guidance.
                if renew_upload_url(&err) {
                    if url_fetches >= policy.upload_url_attempts {
                        return Err(err);
                    }
                    let sleep = next_sleep(policy, &mut jitter, n, &err);
                    sleeper.sleep(sleep).await;
                    url = fetch_url().await?;
                    url_fetches += 1;
                    n += 1;
                    continue;
                }
                return Err(err);
            }
        }
    }
}

/// Runs `b2_finish_large_file` with the timeout reconciliation (R9).
///
/// After a timeout, retry the same file ID and ordered part hashes once. If the
/// retry returns HTTP 400, `get_info` must return `Some` only for the requested
/// finalized version with matching content identity. A self-started upload may
/// use its start digest and length; a resumed upload needs service-verified
/// content identity. HTTP 404 or an inconclusive lookup preserves the original
/// timeout. Other lookup errors propagate.
#[cfg(feature = "unstable-data-plane")]
pub async fn run_finish<T, FF, GF, Fin, Get>(
    policy: &RetryPolicy,
    sleeper: &dyn Sleeper,
    seed: u64,
    finish: Fin,
    get_info: Get,
) -> Result<T, Error>
where
    Fin: FnMut(u32) -> FF,
    FF: Future<Output = Result<T, Error>>,
    Get: FnMut() -> GF,
    GF: Future<Output = Result<Option<T>, Error>>,
{
    run_finish_with_outcome(policy, sleeper, seed, finish, get_info)
        .await
        .map_err(|failure| match failure {
            FinishFailure::BeforeReconciliation(error)
            | FinishFailure::LookupNotFound(error)
            | FinishFailure::OutcomeUnknown(error) => error,
        })
}

/// Whether a finish failure followed a request that may already have committed.
#[cfg(feature = "unstable-data-plane")]
pub(crate) enum FinishFailure {
    BeforeReconciliation(Error),
    LookupNotFound(Error),
    OutcomeUnknown(Error),
}

#[cfg(feature = "unstable-data-plane")]
pub(crate) async fn run_finish_with_outcome<T, FF, GF, Fin, Get>(
    policy: &RetryPolicy,
    sleeper: &dyn Sleeper,
    seed: u64,
    mut finish: Fin,
    mut get_info: Get,
) -> Result<T, FinishFailure>
where
    Fin: FnMut(u32) -> FF,
    FF: Future<Output = Result<T, Error>>,
    Get: FnMut() -> GF,
    GF: Future<Output = Result<Option<T>, Error>>,
{
    let original = match finish(1).await {
        Ok(value) => return Ok(value),
        Err(err) if err.kind() == ErrorKind::Timeout => err,
        // R8 classifies these statuses as ambiguous for non-idempotent requests.
        Err(err) if matches!(err.status(), Some(500 | 502 | 504)) => {
            return Err(FinishFailure::OutcomeUnknown(err));
        }
        Err(err) => return Err(FinishFailure::BeforeReconciliation(err)),
    };

    // One reconciling retry after the timeout.
    let mut jitter = Jitter::new(seed);
    let sleep = next_sleep(policy, &mut jitter, 1, &original);
    sleeper.sleep(sleep).await;

    match finish(2).await {
        Ok(value) => Ok(value),
        Err(err) if err.status() == Some(400) => match get_info().await {
            Ok(Some(finalized)) => Ok(finalized),
            Ok(None) => Err(FinishFailure::OutcomeUnknown(original)),
            Err(err) if err.status() == Some(404) => Err(FinishFailure::LookupNotFound(original)),
            Err(err) => Err(FinishFailure::OutcomeUnknown(err)),
        },
        Err(err) => Err(FinishFailure::OutcomeUnknown(err)),
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
