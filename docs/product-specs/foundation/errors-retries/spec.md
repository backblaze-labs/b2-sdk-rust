---
type: Spec
title: "Errors and retries (foundation)"
description: "Numbered requirements and design for the public Error type and the operation-level retry executor."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/foundation/errors-retries/intent.md
---

# Spec: Errors and retries (foundation)
From: intent.md (Felipe Fumero). Status: ready for review.
Foundation module: every capability returns this `Error` and runs through this executor. Session
re-authorization on an expired token is `foundation/transport-auth`; the typed wire shapes the error
parses are `foundation/core-types`.

## What it does
Defines the public `Error` (a boxed inner, `ErrorKind`, classification accessors, preserved `source()`)
and the retry executor that wraps each operation: it classifies a failure, applies backoff with jitter
and `Retry-After`, renews the upload URL on an upload failure, refuses to replay a non-replayable body or a
non-idempotent call, and reconciles a timed-out `b2_finish_large_file` through `b2_get_file_info`.

## What it does not do
No re-login logic (a non-upload 401 hands off to the refresh gate in `foundation/transport-auth`); no
feature-specific calls (each feature supplies its call and its idempotency class); no persistent or
cross-process retry queue; no circuit breaker or rate limiter beyond honoring `Retry-After`; no retry of a
caller-supplied non-rewindable stream after bytes were sent.

## Limits & caveats
`Retry-After` is clamped to 64s rather than failing fast, so a larger server value is shortened and the
call may retry sooner than the server asked; the cap keeps a worker from stalling for hours. Tries are 5
for API calls and 20 for uploads and downloads, counted per operation, and the executor stops at the first
non-retryable error. The reconciliation for `b2_finish_large_file` only reports success when
`b2_get_file_info` shows the file finalized; otherwise the original error is returned.

Sources: Core SDKs page §9 (defaults) and the Go SDK retry behavior; the B2 error-code table; the
agent-readiness research §3.4–3.5. Where the research disagrees (base 500ms, cap 32s, fail-fast on a large
`Retry-After`), the Core SDKs page wins: 1s base, 64s cap, clamp.

## Requirements

- **R1.** `Error` MUST be `pub struct Error(Box<ErrorImpl>)` with `size_of::<Error>() <= 16`, be
  `Send + Sync + 'static`, and carry a `#[non_exhaustive]` `ErrorKind` (`Api`, `Transport`, `Timeout`,
  `ChecksumMismatch`, `InvalidUrlHost`, `InvalidConfig`, `Serialization`, `StreamIo`). — Verify: a unit
  test asserting `size_of::<Error>() <= 16` and a compile-time `Send + Sync` check, plus an external-crate
  `match` on `ErrorKind` that must include a wildcard arm.
- **R2.** `Error` MUST expose `status()`, `b2_code()`, `request_id()` and `retry_after()`, parsed from the
  B2 error JSON (`status`, `code`, `message`) and the `Retry-After` (integer seconds or HTTP-date) and
  `X-Bz-Request-Id` headers. A missing field MUST yield `None`, not a default. — Verify: a table test over
  synthetic payloads (full, missing code, non-JSON body, HTTP-date `Retry-After`) asserting each accessor.
- **R3.** `is_retryable()` MUST be true for 408, 429, 500, 502, 503, 504 and transient network failures
  (DNS, connect, reset, timeout), and false for 400, 403, `cap_exceeded`, `unauthorized`,
  `ChecksumMismatch` and `InvalidUrlHost`. 401 `expired_auth_token`/`bad_auth_token` are not retried by
  this executor (they trigger the single re-auth in `foundation/transport-auth`). — Verify: a table test
  mapping every row of the B2 error-code table to its expected `is_retryable()` and re-auth outcome.
- **R4.** `Error::source()` MUST preserve the underlying cause chain (I/O, TLS, serde) without exposing
  `reqwest::Error` in the public API, and no error string MAY contain credential or token material. —
  Verify: a test walks `source()` on a wrapped I/O error and asserts the root cause type; the shared
  secret-canary test from `foundation/transport-auth` R5 runs over every `ErrorKind`.
- **R5.** The executor MUST retry up to 5 tries for API calls and 20 for uploads and downloads, with
  exponential backoff starting at 1s, growing each try, capped at 64s, plus jitter. — Verify: a
  mock-clock test scripts a failure sequence and asserts the exact try counts (5 and 20) and that each
  sleep lies within `[0, min(64s, 1s * 2^n)]` plus jitter bound.
- **R6.** When a response carries `Retry-After`, the executor MUST sleep that duration instead of the
  computed backoff, clamped to 64s (`Retry-After: 3` sleeps 3s; `Retry-After: 3600` sleeps 64s). —
  Verify: a mock-clock test for 3s, 3600s and an HTTP-date value, asserting the recorded sleep durations.
- **R7.** On an upload failure (401 on the upload token, 408, 429, 5xx, broken pipe or reset) the executor
  MUST discard the upload URL and call `b2_get_upload_url` / `b2_get_upload_part_url` (up to 5 attempts)
  and MUST NOT call `b2_authorize_account` in response. A 401 from `b2_get_upload_url` itself follows the
  non-upload refresh path. — Verify: a mock-transport test fails an upload with 503 and asserts a new
  upload-URL call, zero authorize calls, and a different upload URL on the retry.
- **R8.** The executor MUST retry a single upload only when its body is replayable (`Bytes`, a slice, or a
  rewindable file range) and otherwise return a clear non-retryable error. Calls marked non-idempotent
  (`b2_create_key`, `b2_hide_file`) MUST be retried only on pre-transmission failures (DNS, connect, TLS
  handshake) or an explicit 429/503, never after a read timeout. — Verify: one test with a
  single-pass stream asserts exactly one attempt and the non-retryable error; one asserts zero retries of
  `b2_create_key` after a read timeout and one retry after a 429.
- **R9.** On a timeout from `b2_finish_large_file` followed by a 400 on retry, the executor MUST call
  `b2_get_file_info` and return success when the file exists with `action == "upload"`; otherwise it MUST
  return the original error. — Verify: a mock sequence (timeout, then 400, then a finalized file-info
  response) asserts `Ok(FileInfo)`; a variant with no such file asserts the original `Err`.
- **R10.** The retry executor module MUST be covered by a mutation gate and a concurrency check: many
  tasks retrying at once MUST NOT share backoff state or exceed their own try budget. — Verify:
  `cargo-mutants` on the retry module has zero surviving mutants in CI, and a barrier-synchronized test
  with 32 concurrent failing operations asserts each makes exactly its own 5 tries.

## Design

`src/error.rs` holds `Error`, the private `ErrorImpl` (kind, optional status, code, message, request ID,
`Retry-After`, boxed `source`), and `ErrorKind`. Classification is a single function over
(status, code, transport failure) shared by `is_retryable()` and the executor, so the two cannot disagree.
Error construction from a response lives here and parses the B2 JSON through the types in
`foundation/core-types`.

`src/retry/` holds the executor: `RetryPolicy` (tries, base, cap, jitter, retry-after cap, defaults from
§9), an injectable `Clock`/`Sleeper` trait so tests record sleeps with a mock, and the `Idempotency` and
`CallClass` (`Api`, `Transfer`, `Upload`) markers each feature passes with its call. The loop is
`async` on tokio, runs one attempt, classifies the result, and either returns, sleeps and retries, renews
the upload URL, or hands a 401 to the refresh gate. Upload URL renewal and the finish reconciliation are
small, separately tested helpers called from the loop. Jitter uses `rand` with a seedable RNG for
deterministic tests.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| `Error` at most 16 bytes, `#[non_exhaustive]` kind | R1 |
| No `anyhow` or `reqwest::Error` in public API | R4 |
| Credentials never in errors | R4 (secret canary) |
| Testable without real sleeping | R5, R6 via the injectable clock |
| Core SDKs §9 defaults win | R5, R6 (1s, 64s, 5 and 20 tries, clamp) |

## Open questions from the intent

- `Retry-After` above the cap: resolved — clamp to 64s. (R6)
- Non-idempotent calls after a read timeout: resolved — not retried; only pre-transmission failures or an
  explicit 429/503. (R8)

## Areas of concern

1. Retrying a non-idempotent call (`b2_create_key`, `b2_hide_file`) can create a duplicate key or hide
   marker. Owner: Applied AI. Covered by R8 and the retry-module mutation gate.
2. The upload-versus-login rule is easy to invert; calling `b2_authorize_account` on an upload failure
   wastes a login and hides the real fault. Owner: Applied AI. Covered by R7.
3. Backoff and try-count arithmetic is off-by-one prone; a surviving mutant here silently changes SLAs.
   Owner: Applied AI. Covered by R5, R6 and R10.
