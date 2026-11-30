---
type: Plan
title: "Errors and retries (foundation)"
description: "Build steps and green condition for errors-retries."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/foundation/errors-retries/spec.md
---
# Plan: Errors and retries (foundation) (from intent.md and spec.md)

Wave: 0. Depends on: core-types.

## Files that change
- `src/error.rs` (new) — `Error(Box<ErrorImpl>)`, `ErrorKind`, accessors, single classification function.
- `src/retry/mod.rs`, `src/retry/policy.rs`, `src/retry/clock.rs` (new) — executor, `RetryPolicy`, injectable `Clock`/`Sleeper`, `Idempotency` and `CallClass`. The spec's Design uses a `src/retry/` directory where ARCHITECTURE.md lists `src/retry.rs`; update the map in the same change.
- `src/lib.rs`, `Cargo.toml` — `rand`, `tokio`, `httpdate` (or equivalent) as needed.
- `tests/errors.rs`, `tests/retry.rs`, `tests/retry_concurrency.rs` (new); `tests/fixtures/v4/` is reused (error body); `.changes/unreleased/<fragment>.yaml` (new).
- Depends on `src/transport/` (`MockTransport`) from transport-auth for the upload and reconciliation tests; if built before it, use a local scripted fake and swap when `transport-auth` lands.

## Order of work
1. `Error` and `ErrorKind` (`#[non_exhaustive]`), boxed inner, `size_of <= 16`, `Send + Sync + 'static` (R1).
2. Parse B2 error JSON via core-types and the `Retry-After` (integer seconds; HTTP-date accepted) and `X-Bz-Request-Id` headers; non-JSON body becomes message; missing field is `None` (R2).
3. One classification function over (status, code, transport failure); `is_retryable()` per the B2 error-code table; 401 expiry codes not retried here (R3).
4. `source()` chain preserved without exposing `reqwest::Error`; wire the shared secret-canary over every `ErrorKind` (R4).
5. `RetryPolicy` defaults from Core SDKs §9 (5 API / 20 transfer tries, 1s base, x2, 64s cap, +/-10% jitter, final sleep <= 64s); injectable clock and seedable RNG (R5).
6. `Retry-After` overrides backoff, clamped to 64s, honored only on 408/429/5xx (R6).
7. Upload failure path: discard URL, call `b2_get_upload_url`/`b2_get_upload_part_url` up to 5 times, never `b2_authorize_account`; 429 or positive `Retry-After` retries the same URL; `more than one upload using auth token` 400 renews (R7).
8. Replayable-body check and idempotency classes (blazer's `Idempotent` list; unknown defaults to non-idempotent; non-idempotent retried only on pre-transmission failure or explicit 408/429/503) (R8).
9. `b2_finish_large_file` reconciliation through `b2_get_file_info` (`action == "upload"`) (R9).
10. Concurrency check (32 tasks, no shared backoff state) and `cargo-mutants` on `src/retry/` (R10); `make verify`; changie fragment.

## Risks
- Area 1 (duplicate key or hide marker from retrying a non-idempotent call): R8 tests and the retry mutation gate.
- Area 2 (upload-versus-login inversion): R7 asserts zero authorize calls.
- Area 3 (off-by-one in backoff/try counts): R5, R6, R10; zero surviving mutants.

## Done — green condition (ALL must hold before the next feature)
- `make verify` is green (fmt, clippy -D warnings, tests, docs, review-tooling tests); paste the output.
- These tests pass and each FAILS when its requirement's code is reverted:
  - R1: `size_of::<Error>() <= 16` test, compile-time `Send + Sync` check, external-crate `ErrorKind` match with wildcard arm.
  - R2: table test over synthetic payloads (full, missing code, non-JSON body, HTTP-date `Retry-After`).
  - R3: table test mapping every B2 error-code row to `is_retryable()` and re-auth outcome.
  - R4: `source()`-walk test on a wrapped I/O error, and the secret-canary over every `ErrorKind`.
  - R5: mock-clock test asserting exact try counts (5 and 20) and each sleep within `[0.9, 1.1] * min(64s, 1s * 2^(n-1))`.
  - R6: mock-clock test for `Retry-After` 3s, 3600s (sleeps 64s) and an HTTP-date value.
  - R7: upload-503 test asserting a new upload-URL call, zero authorize calls and a different upload URL.
  - R8: single-pass-stream one-attempt test; `b2_create_key` zero-retries-after-read-timeout and one-retry-after-429 test.
  - R9: timeout/400/finalized-file-info sequence returns `Ok(FileInfo)`; the no-such-file variant returns the original `Err`.
  - R10: 32-concurrent-operations test (each exactly 5 tries) and `cargo-mutants` on the retry module with zero surviving mutants.
- A `.changes/unreleased` changie fragment is added.
- Foundation has NO demo stub — it is proven by the tests above + make verify.
If not green after 3 focused attempts: file an issue "errors-retries: <blocker>" with the failing output and continue (foundation blocks the run, so flag it prominently).
