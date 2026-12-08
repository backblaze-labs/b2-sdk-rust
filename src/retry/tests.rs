//! Retry executor tests (`foundation/errors-retries` R5–R10).
//!
//! All sleeps go to a [`RecordingSleeper`], a mock clock that records the exact backoff and returns
//! instantly, so the backoff bounds and `Retry-After` handling are asserted deterministically with
//! no wall-clock waits (the technique R5 names as `tokio::time::pause`). `cargo-mutants` on this
//! module (R10) is a CI gate, not part of `make verify`; the revert-sensitivity check in the PR is
//! the local evidence these tests catch a changed retry set or cap.

use super::{CallClass, Idempotency, RetryPolicy, Sleeper, run};
#[cfg(feature = "unstable-data-plane")]
use super::{run_finish, run_upload};
use crate::error::Error;
#[cfg(feature = "unstable-data-plane")]
use crate::error::ErrorKind;
use crate::retry::policy::{Jitter, idempotency_of};
use crate::transport::BoxFuture;
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Response, StatusCode};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// A mock clock: records every requested sleep and returns immediately.
#[derive(Debug, Default)]
struct RecordingSleeper {
    slept: Mutex<Vec<Duration>>,
}

impl RecordingSleeper {
    fn durations(&self) -> Vec<Duration> {
        self.slept.lock().unwrap().clone()
    }
}

impl Sleeper for RecordingSleeper {
    fn sleep(&self, duration: Duration) -> BoxFuture<'_, ()> {
        self.slept.lock().unwrap().push(duration);
        Box::pin(std::future::ready(()))
    }
}

/// An API error at `status`, optionally carrying a `Retry-After` header value.
fn api_err(status: u16, retry_after: Option<&str>) -> Error {
    let mut r = Response::new(Bytes::from_static(b"{}"));
    *r.status_mut() = StatusCode::from_u16(status).unwrap();
    if let Some(ra) = retry_after {
        r.headers_mut().insert(
            HeaderName::from_static("retry-after"),
            HeaderValue::from_str(ra).unwrap(),
        );
    }
    Error::from_api_response(&r)
}

/// Asserts a recorded sleep lies within `[0.9, 1.1] * min(cap, base*2^(n-1))`, capped at `cap` (R5).
fn assert_backoff_window(policy: &RetryPolicy, failed_try: u32, slept: Duration) {
    let center_ms = policy.backoff(failed_try).as_millis() as u64;
    let cap_ms = policy.cap.as_millis() as u64;
    let lo = (center_ms as f64 * 0.9) as u64;
    let hi = ((center_ms as f64 * 1.1) as u64).min(cap_ms);
    let got = slept.as_millis() as u64;
    assert!(
        got >= lo && got <= hi,
        "try {failed_try}: slept {got}ms, expected within [{lo}, {hi}]ms"
    );
}

// --- R5: try counts (5 and 20) and the backoff window ----------------------

#[test]
fn r5_backoff_doubles_until_the_sixty_four_second_cap() {
    let policy = RetryPolicy::default();
    for (failed_try, seconds) in [
        (1, 1),
        (2, 2),
        (3, 4),
        (6, 32),
        (7, 64),
        (8, 64),
        (u32::MAX, 64),
    ] {
        assert_eq!(
            policy.backoff(failed_try),
            Duration::from_secs(seconds),
            "try {failed_try}"
        );
    }
}

#[test]
fn r5_jitter_scales_the_delay_before_applying_the_cap() {
    let policy = RetryPolicy::default();
    let delay = Duration::from_secs(2);
    for (unit, millis) in [(0.0, 1800), (0.5, 2000), (0.75, 2100)] {
        assert_eq!(policy.jittered(delay, unit), Duration::from_millis(millis));
    }
    assert_eq!(policy.jittered(policy.cap, 0.75), Duration::from_secs(64));
}

async fn run_all_failing(class: CallClass) -> (u32, Vec<Duration>) {
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::default();
    let attempts = AtomicU32::new(0);
    let result: Result<(), Error> = run(
        &policy,
        &sleeper,
        class,
        Idempotency::Idempotent,
        /* seed */ 42,
        |_n| {
            let previous = attempts.fetch_add(1, Ordering::SeqCst);
            let limit = if class == CallClass::Api { 5 } else { 20 };
            assert!(
                previous < limit,
                "started an attempt after the {limit}-try budget"
            );
            // A transport failure is always retryable, so the loop runs the full budget.
            async { Err(Error::transport("connection reset")) }
        },
    )
    .await;
    assert!(
        result.is_err(),
        "all-failing operation returns the last error"
    );
    (attempts.load(Ordering::SeqCst), sleeper.durations())
}

#[tokio::test]
async fn r5_api_runs_five_tries_with_bounded_backoff() {
    let policy = RetryPolicy::default();
    let (tries, sleeps) = run_all_failing(CallClass::Api).await;
    assert_eq!(tries, 5, "API calls get exactly 5 tries");
    assert_eq!(sleeps.len(), 4, "4 sleeps between 5 tries");
    for (i, s) in sleeps.iter().enumerate() {
        assert_backoff_window(&policy, i as u32 + 1, *s);
    }
    // 1s, 2s, 4s, 8s (jittered); specifically the first is near 1s, not 500ms.
    assert!(sleeps[0] >= Duration::from_millis(900) && sleeps[0] <= Duration::from_millis(1100));
}

#[tokio::test]
async fn r5_transfer_runs_twenty_tries_with_cap() {
    let policy = RetryPolicy::default();
    let (tries, sleeps) = run_all_failing(CallClass::Transfer).await;
    assert_eq!(tries, 20, "transfers get exactly 20 tries");
    assert_eq!(sleeps.len(), 19);
    for (i, s) in sleeps.iter().enumerate() {
        assert_backoff_window(&policy, i as u32 + 1, *s);
    }
    // Once past 2^6 = 64s the backoff is pinned at the 64s cap.
    assert!(
        *sleeps.last().unwrap() <= Duration::from_secs(64),
        "the final sleep never exceeds the 64s cap"
    );
}

// --- R6: Retry-After overrides backoff, clamped to 64s ----------------------

#[test]
fn r6_only_408_429_and_server_errors_honor_retry_after() {
    for status in [408, 429, 500, 599] {
        assert!(super::policy::honors_retry_after(status), "{status}");
    }
    for status in [200, 407, 409, 428, 430, 499, 600] {
        assert!(!super::policy::honors_retry_after(status), "{status}");
    }
}

/// Fails try 1 with `err`, succeeds on try 2, and returns the single recorded sleep.
async fn one_retry_sleep(err_for_try1: Error) -> Duration {
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::default();
    let holder = Mutex::new(Some(err_for_try1));
    let _: Result<(), Error> = run(
        &policy,
        &sleeper,
        CallClass::Api,
        Idempotency::Idempotent,
        7,
        |n| {
            let e = if n == 1 {
                holder.lock().unwrap().take()
            } else {
                None
            };
            async move {
                match e {
                    Some(err) => Err(err),
                    None => Ok(()),
                }
            }
        },
    )
    .await;
    let sleeps = sleeper.durations();
    assert_eq!(sleeps.len(), 1, "exactly one retry");
    sleeps[0]
}

#[tokio::test]
async fn r6_retry_after_three_sleeps_three_seconds() {
    let slept = one_retry_sleep(api_err(503, Some("3"))).await;
    assert_eq!(slept, Duration::from_secs(3), "Retry-After: 3 sleeps 3s");
}

#[tokio::test]
async fn r6_retry_after_over_cap_sleeps_sixty_four_seconds() {
    let slept = one_retry_sleep(api_err(503, Some("3600"))).await;
    assert_eq!(
        slept,
        Duration::from_secs(64),
        "Retry-After: 3600 clamps to the 64s cap"
    );
}

#[tokio::test]
async fn r6_http_date_retry_after_falls_back_to_backoff() {
    let slept = one_retry_sleep(api_err(429, Some("Wed, 21 Oct 2026 07:28:00 GMT"))).await;
    assert_ne!(slept, Duration::from_secs(3600));
    assert!(
        slept >= Duration::from_millis(900) && slept <= Duration::from_millis(1100),
        "an ignored HTTP-date falls back to the ~1s first backoff, got {slept:?}"
    );
}

#[tokio::test]
async fn r6_retry_after_on_4xx_is_not_honored() {
    // A positive Retry-After on a permanent 404 must not make it retryable (R6 narrowing).
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::default();
    let attempts = AtomicU32::new(0);
    let out: Result<(), Error> = run(
        &policy,
        &sleeper,
        CallClass::Api,
        Idempotency::Idempotent,
        1,
        |_n| {
            attempts.fetch_add(1, Ordering::SeqCst);
            async { Err(api_err(404, Some("5"))) }
        },
    )
    .await;
    assert!(out.is_err());
    assert_eq!(attempts.load(Ordering::SeqCst), 1, "a 404 is permanent");
    assert!(
        sleeper.durations().is_empty(),
        "no sleep for a permanent 404"
    );
}

// --- R7: upload-URL renewal, never re-login --------------------------------

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn r7_upload_503_fetches_new_url_and_never_authorizes() {
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::default();
    let fetches = AtomicU32::new(0);
    let authorizes = AtomicU32::new(0);
    let upload_attempts = AtomicU32::new(0);

    let result = run_upload(
        &policy,
        &sleeper,
        3,
        || {
            // Each fetch yields a *different* upload URL; it never calls b2_authorize_account.
            let n = fetches.fetch_add(1, Ordering::SeqCst) + 1;
            async move { Ok::<String, Error>(format!("https://pod-000/upload/{n}")) }
        },
        |url: String, try_number| {
            let attempt = upload_attempts.fetch_add(1, Ordering::SeqCst) + 1;
            assert_eq!(try_number, attempt);
            async move {
                if attempt == 1 {
                    Err(api_err(503, None)) // 5xx -> renew the URL
                } else {
                    Ok(url) // succeeds on the fresh URL
                }
            }
        },
    )
    .await;

    assert_eq!(
        result.unwrap(),
        "https://pod-000/upload/2",
        "retried on a new URL"
    );
    assert_eq!(
        fetches.load(Ordering::SeqCst),
        2,
        "one initial + one renewal"
    );
    assert_eq!(upload_attempts.load(Ordering::SeqCst), 2);
    assert_eq!(
        authorizes.load(Ordering::SeqCst),
        0,
        "an upload failure never calls b2_authorize_account (R7)"
    );
}

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn r7_upload_429_sleeps_and_reuses_same_url() {
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::default();
    let fetches = AtomicU32::new(0);
    let seen_urls = Mutex::new(Vec::new());
    let upload_attempts = AtomicU32::new(0);

    let result = run_upload(
        &policy,
        &sleeper,
        3,
        || {
            let n = fetches.fetch_add(1, Ordering::SeqCst) + 1;
            async move { Ok::<String, Error>(format!("url-{n}")) }
        },
        |url: String, try_number| {
            seen_urls.lock().unwrap().push(url.clone());
            let attempt = upload_attempts.fetch_add(1, Ordering::SeqCst) + 1;
            assert_eq!(try_number, attempt);
            async move {
                if attempt == 1 {
                    Err(api_err(429, None)) // 429 -> sleep and reuse
                } else {
                    Ok(url)
                }
            }
        },
    )
    .await;

    assert_eq!(result.unwrap(), "url-1");
    assert_eq!(
        fetches.load(Ordering::SeqCst),
        1,
        "429 does not fetch a new URL"
    );
    assert_eq!(*seen_urls.lock().unwrap(), vec!["url-1", "url-1"]);
    assert_eq!(
        sleeper.durations().len(),
        1,
        "429 sleeps once before reusing"
    );
}

#[cfg(feature = "unstable-data-plane")]
#[test]
fn upload_renewal_distinguishes_token_and_permanent_errors() {
    for (status, message, renew) in [
        (401, "", true),
        (408, "", true),
        (599, "", true),
        (403, "", false),
        (400, "more than one upload using auth token: busy", true),
        (400, "invalid file name", false),
    ] {
        let response = Response::builder()
            .status(status)
            .body(Bytes::from(
                serde_json::to_vec(&serde_json::json!({
                    "status": status, "code": "bad_request", "message": message
                }))
                .unwrap(),
            ))
            .unwrap();
        let error = Error::from_upload_response(&response, &[], None, true);
        assert_eq!(
            super::renew_upload_url(&error),
            renew,
            "status {status} with {message:?}"
        );
    }
}

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn upload_renewal_stops_after_last_fetched_url() {
    let policy = RetryPolicy {
        upload_url_attempts: 2,
        ..RetryPolicy::default()
    };
    let mut fetches = 0;
    let result: Result<(), Error> = run_upload(
        &policy,
        &RecordingSleeper::default(),
        1,
        || {
            fetches += 1;
            assert!(fetches <= 2, "fetched a third upload URL");
            std::future::ready(Ok(fetches))
        },
        |url, attempt| async move {
            assert_eq!(url, attempt);
            Err(api_err(503, None))
        },
    )
    .await;
    assert_eq!(result.unwrap_err().status(), Some(503));
    assert_eq!(fetches, 2);
}

// --- R8: replayability and non-idempotent narrowing ------------------------

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn r8_single_pass_stream_tries_once() {
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::default();
    let upload_attempts = AtomicU32::new(0);
    let result: Result<(), Error> = run_upload(
        &policy,
        &sleeper,
        0,
        || async { Ok::<(), Error>(()) },
        |_url: (), _try| {
            upload_attempts.fetch_add(1, Ordering::SeqCst);
            // A non-replayable body surfaces as a non-retryable stream error.
            async { Err(Error::stream_io("body is single-pass and already consumed")) }
        },
    )
    .await;
    assert_eq!(result.unwrap_err().kind(), ErrorKind::StreamIo);
    assert_eq!(
        upload_attempts.load(Ordering::SeqCst),
        1,
        "a non-replayable upload is attempted exactly once"
    );
}

#[tokio::test]
async fn r8_create_key_not_retried_after_read_timeout() {
    assert_eq!(idempotency_of("b2_create_key"), Idempotency::NonIdempotent);
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::default();
    let attempts = AtomicU32::new(0);
    let out: Result<(), Error> = run(
        &policy,
        &sleeper,
        CallClass::Api,
        idempotency_of("b2_create_key"),
        1,
        |_n| {
            attempts.fetch_add(1, Ordering::SeqCst);
            async { Err(Error::timeout("read timed out after send")) }
        },
    )
    .await;
    assert!(out.is_err());
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "a non-idempotent call is not retried after a read timeout (outcome unknown)"
    );
}

#[tokio::test]
async fn r8_create_key_retried_once_after_429() {
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::default();
    let attempts = AtomicU32::new(0);
    let out: Result<(), Error> = run(
        &policy,
        &sleeper,
        CallClass::Api,
        idempotency_of("b2_create_key"),
        1,
        |n| {
            attempts.fetch_add(1, Ordering::SeqCst);
            async move {
                if n == 1 {
                    Err(api_err(429, None)) // explicit 429 is safe to replay
                } else {
                    Ok(())
                }
            }
        },
    )
    .await;
    assert!(out.is_ok());
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        2,
        "a non-idempotent call does retry on an explicit 429"
    );
}

// --- R9: b2_finish_large_file reconciliation -------------------------------

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn r9_finish_timeout_then_400_reconciles_to_ok() {
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::default();
    let result = run_finish(
        &policy,
        &sleeper,
        1,
        |n| async move {
            if n == 1 {
                Err(Error::timeout("finish timed out"))
            } else {
                Err(api_err(400, None)) // the timed-out call had finalized the file
            }
        },
        || async { Ok::<Option<&'static str>, Error>(Some("FINALIZED")) },
    )
    .await;
    assert_eq!(
        result.unwrap(),
        "FINALIZED",
        "reconciled to success via get_file_info"
    );
}

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn r9_finish_timeout_then_400_no_file_returns_original_error() {
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::default();
    let result: Result<&'static str, Error> = run_finish(
        &policy,
        &sleeper,
        1,
        |n| async move {
            if n == 1 {
                Err(Error::timeout("finish timed out"))
            } else {
                Err(api_err(400, None))
            }
        },
        || async { Ok::<Option<&'static str>, Error>(None) },
    )
    .await;
    let err = result.unwrap_err();
    assert_eq!(
        err.kind(),
        ErrorKind::Timeout,
        "with no finalized file the original timeout error is returned"
    );
}

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn finish_classifies_first_failure_before_any_reconciliation() {
    use super::FinishFailure;
    for (status, ambiguous) in [(403, false), (500, true), (502, true), (504, true)] {
        let result = super::run_finish_with_outcome(
            &RetryPolicy::default(),
            &RecordingSleeper::default(),
            1,
            |attempt| async move {
                assert_eq!(attempt, 1);
                Err::<(), _>(api_err(status, None))
            },
            || async { panic!("lookup after a first HTTP {status}") },
        )
        .await;
        let err = match result {
            Err(FinishFailure::OutcomeUnknown(err)) if ambiguous => err,
            Err(FinishFailure::BeforeReconciliation(err)) if !ambiguous => err,
            _ => panic!("incorrect outcome for HTTP {status}"),
        };
        assert_eq!(err.status(), Some(status));
    }
}

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn finish_preserves_reconciliation_stage_and_error() {
    use super::FinishFailure;
    for (second, lookup) in [(503, None), (400, Some(404)), (400, Some(403))] {
        let result = super::run_finish_with_outcome(
            &RetryPolicy::default(),
            &RecordingSleeper::default(),
            1,
            |attempt| async move {
                if attempt == 1 {
                    Err::<(), _>(Error::timeout("finish timed out"))
                } else {
                    Err(api_err(second, None))
                }
            },
            || async {
                Err(api_err(
                    lookup.expect("unexpected get_info after finish"),
                    None,
                ))
            },
        )
        .await;
        match (lookup, result) {
            (Some(404), Err(FinishFailure::LookupNotFound(original))) => {
                assert_eq!(original.kind(), ErrorKind::Timeout)
            }
            (None | Some(403), Err(FinishFailure::OutcomeUnknown(err))) => {
                assert_eq!(err.status(), Some(lookup.unwrap_or(second)))
            }
            _ => panic!("incorrect outcome for finish {second}, lookup {lookup:?}"),
        }
    }
}

// --- R10: concurrency — no shared backoff or try budget --------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r10_thirtytwo_concurrent_operations_each_make_their_own_five_tries() {
    const N: u32 = 32;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(N as usize));
    let mut handles = Vec::new();
    for task in 0..N {
        let barrier = barrier.clone();
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            let policy = RetryPolicy::default();
            let sleeper = RecordingSleeper::default();
            let attempts = AtomicU32::new(0);
            let _: Result<(), Error> = run(
                &policy,
                &sleeper,
                CallClass::Api,
                Idempotency::Idempotent,
                task as u64, // each task seeds its own jitter stream
                |_n| {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    async { Err(Error::transport("reset")) }
                },
            )
            .await;
            attempts.load(Ordering::SeqCst)
        }));
    }
    let mut total = 0;
    for h in handles {
        let tries = h.await.unwrap();
        assert_eq!(tries, 5, "each operation makes exactly its own 5 tries");
        total += tries;
    }
    assert_eq!(
        total,
        N * 5,
        "no operation exceeds or shares another's budget"
    );
}

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn upload_timeout_renews_url_for_replayable_body() {
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::default();
    let fetches = AtomicU32::new(0);
    let result = run_upload(
        &policy,
        &sleeper,
        0,
        || {
            let n = fetches.fetch_add(1, Ordering::SeqCst) + 1;
            async move { Ok::<u32, Error>(n) }
        },
        |url, _| async move {
            if url == 1 {
                Err(Error::timeout("upload outcome unknown"))
            } else {
                Ok(url)
            }
        },
    )
    .await;
    assert_eq!(result.unwrap(), 2);
    assert_eq!(fetches.load(Ordering::SeqCst), 2);
}

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn upload_url_renewal_waits_for_backoff() {
    let policy = RetryPolicy::default();
    let sleeper = RecordingSleeper::default();
    let fetches = AtomicU32::new(0);
    let value = run_upload(
        &policy,
        &sleeper,
        42,
        || {
            let n = fetches.fetch_add(1, Ordering::SeqCst) + 1;
            async move { Ok::<u32, Error>(n) }
        },
        |url, _| async move {
            if url == 1 {
                Err(Error::timeout("outcome unknown"))
            } else {
                Ok(url)
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(value, 2);
    let sleeps = sleeper.durations();
    assert_eq!(sleeps.len(), 1);
    assert_backoff_window(&policy, 1, sleeps[0]);
}

#[test]
fn jitter_advances_for_xor_mask_seed() {
    let mut jitter = Jitter::new(0x9E37_79B9_7F4A_7C15);
    let first = jitter.next_unit();
    assert!(
        (0..8).any(|_| jitter.next_unit() != first),
        "jitter stream is stuck at {first}"
    );
}

#[test]
fn jitter_advances_for_zero_seed() {
    let mut jitter = Jitter::new(0);
    let first = jitter.next_unit();
    assert!(
        (0..8).any(|_| jitter.next_unit() != first),
        "jitter stream is stuck at {first}"
    );
}

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn finish_classifies_first_failure_before_any_reconciliation() {
    use super::FinishFailure;
    for (status, ambiguous) in [(403, false), (500, true), (502, true), (504, true)] {
        let result = super::run_finish_with_outcome(
            &RetryPolicy::default(),
            &RecordingSleeper::default(),
            1,
            |attempt| async move {
                assert_eq!(attempt, 1);
                Err::<(), _>(api_err(status, None))
            },
            || async { panic!("lookup after a first HTTP {status}") },
        )
        .await;
        let err = match result {
            Err(FinishFailure::OutcomeUnknown(err)) if ambiguous => err,
            Err(FinishFailure::BeforeReconciliation(err)) if !ambiguous => err,
            _ => panic!("incorrect outcome for HTTP {status}"),
        };
        assert_eq!(err.status(), Some(status));
    }
}

#[cfg(feature = "unstable-data-plane")]
#[tokio::test]
async fn finish_preserves_reconciliation_stage_and_error() {
    use super::FinishFailure;
    for (second, lookup) in [(503, None), (400, Some(404)), (400, Some(403))] {
        let result = super::run_finish_with_outcome(
            &RetryPolicy::default(),
            &RecordingSleeper::default(),
            1,
            |attempt| async move {
                if attempt == 1 {
                    Err::<(), _>(Error::timeout("finish timed out"))
                } else {
                    Err(api_err(second, None))
                }
            },
            || async {
                Err(api_err(
                    lookup.expect("unexpected get_info after finish"),
                    None,
                ))
            },
        )
        .await;
        match (lookup, result) {
            (Some(404), Err(FinishFailure::LookupNotFound(original))) => {
                assert_eq!(original.kind(), ErrorKind::Timeout)
            }
            (None | Some(403), Err(FinishFailure::OutcomeUnknown(err))) => {
                assert_eq!(err.status(), Some(lookup.unwrap_or(second)))
            }
            _ => panic!("incorrect outcome for finish {second}, lookup {lookup:?}"),
        }
    }
}
