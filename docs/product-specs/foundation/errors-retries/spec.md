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
Upload URL renewal and multipart finish helpers and their upload-specific retry settings require
`unstable-data-plane`. Generic retry, idempotency classification, and backoff are available by default.
Construct `RetryPolicy` with `Default` and assign public fields so that the same code works whether a
dependency enables Preview. Match `CallClass` with a wildcard for the same reason.

## What it does not do
No re-login logic (a non-upload 401 hands off to the refresh gate in `foundation/transport-auth`); no
feature-specific calls (each feature supplies its call and its idempotency class); no persistent or
cross-process retry queue; no circuit breaker or rate limiter beyond honoring `Retry-After`; no retry of a
caller-supplied non-rewindable stream after bytes were sent.

## Limits & caveats
`Retry-After` is clamped to 64s rather than failing fast, so a larger server value is shortened and the
call may retry sooner than the server asked; the cap keeps a worker from stalling for hours. Tries are 5
for API calls and 20 for uploads and downloads, counted per operation, and the executor stops at the first
non-retryable error. A successful finish retry confirms the ordered part checksums. After a 400 on
that retry, file info can confirm success only for the requested finalized version with matching
content identity (R9). B2 normally reports `contentSha1: "none"` for large files, so the lookup
can leave a resumed finish unresolved even when it succeeded. A lookup 404 or inconclusive identity
preserves the original timeout. Other lookup errors propagate.

Sources: Core SDKs page §9 (defaults) and the Go SDK retry behavior (blazer `base/base.go`
`Action`/`MaxRetries`/`Backoff`/`parseRetryAfterSeconds`, `b2/backend.go` `withBackoff`/`withReauth`,
`internal/retry/retry.go`); the B2 error-code table; the agent-readiness research §3.4–3.5. Where the
research disagrees (base 500ms, cap 32s, fail-fast on a large `Retry-After`), the Core SDKs page wins: 1s
base, 64s cap, clamp.

Deliberate divergences from blazer, all following Core SDKs §9 (the stated parity target for defaults, and
the page wins over the Go guide): (1) blazer caps `Retry-After` at 30s (`base/base.go`
`parseRetryAfterSeconds`, `Backoff`; `internal/retry` `Backoff` also caps at 30s); this SDK clamps at 64s.
(2) Blazer's base delay is 500ms doubling, with +/-1% jitter (`internal/retry/retry.go` `Backoff`,
`Jitter`); this SDK starts at 1s with the jitter in R5. (3) Blazer's `MaxRetries` is 5 (API) / 20
(upload, download) retries after the first attempt, i.e. 6 / 21 attempts; this SDK counts total tries
(5 / 20) per Core SDKs §9.

## Requirements

- **R1.** `Error` MUST be `pub struct Error(Box<ErrorImpl>)` with `size_of::<Error>() <= 16`, be
  `Send + Sync + 'static`, and carry a `#[non_exhaustive]` `ErrorKind` (`Api`, `Transport`, `Timeout`,
  `ChecksumMismatch`, `InvalidUrlHost`, `InvalidConfig`, `Serialization`, `StreamIo`). — Verify: a unit
  test asserting `size_of::<Error>() <= 16` and a compile-time `Send + Sync` check, plus an external-crate
  `match` on `ErrorKind` that must include a wildcard arm.
- **R2.** `Error` MUST expose `status()`, `b2_code()`, `request_id()` and `retry_after()`, parsed from the
  B2 error JSON (`status`, `code`, `message`; blazer `internal/b2types/b2types.go` `ErrorMessage`) and
  the `Retry-After` and `X-Bz-Request-Id` headers. `Retry-After` is parsed as integer seconds (blazer,
  `parseRetryAfterSeconds`: non-integer ignored, value <= 0 treated as absent); HTTP-date support is a
  recommendation (blazer ignores a date and falls back to backoff). `X-Bz-Request-Id` is a recommendation
  (request-ID extraction remains unverified live). The SDK MUST omit unstructured response bodies.
  It retains safe structured diagnostics after stripping CR/LF and redacting recognized credentials.
  A missing field MUST yield `None`, not a default. — Verify: tests over synthetic payloads
  (full response, missing code, omitted non-JSON body, HTTP-date `Retry-After`) asserting each
  accessor, plus `api_ingress_preserves_safe_structured_diagnostics_on_one_line`.
- **R3.** `is_retryable()` MUST be true for 408, 429, 500, 502, 503, 504 and transient network failures
  (DNS, connect, reset, timeout), and false for 400, 403, `cap_exceeded`, `unauthorized`,
  `ChecksumMismatch` and `InvalidUrlHost`. The retry set matches blazer `Action` (`base/base.go`: 408, 429,
  500, 502, 503, 504, plus transport failures with status 0); non-idempotent calls narrow it per R8. 401
  `expired_auth_token`/`bad_auth_token` are not retried by this executor (they trigger the single re-auth
  in `foundation/transport-auth`). — Verify: a table test
  mapping every row of the B2 error-code table to its expected `is_retryable()` and re-auth outcome.
- **R4.** `Error::source()` MUST preserve caller-provided typed causes unchanged for inspection and
  downcasting. SDK Display and Debug MUST omit their text. Custom transport failures MUST retain
  their classification and use a fixed SDK diagnostic without exposing the raw transport text or
  attaching the raw transport error as a source. The built-in transport MAY retain diagnostics it
  has already redacted, without exposing `reqwest::Error` in the public API. — Verify:
  `upload_stream_keeps_caller_io_source_without_printing_it`,
  `session_store_keeps_caller_io_source_without_printing_it`,
  `custom_transport_does_not_expose_opaque_auth_diagnostics`,
  `built_in_transport_keeps_its_redacted_host_diagnostic`, and the exhaustive canary test for SDK
  Display and Debug.
- **R5.** The executor MUST retry up to 5 tries for API calls and 20 for uploads and downloads, with
  exponential backoff starting at 1s, doubling each try, capped at 64s, with +/-10% multiplicative jitter
  (the final sleep never exceeds 64s). The jitter width is a recommendation: blazer uses +/-1%
  (`internal/retry/retry.go` `Jitter`), too narrow to spread a thundering herd; Core SDKs says only
  "small jitter". Try counts follow Core SDKs (see divergence note above). — Verify: a
  mock-clock test scripts a failure sequence and asserts the exact try counts (5 and 20) and that the
  sleep before retry n lies within `[0.9, 1.1] * min(64s, 1s * 2^(n-1))`, capped at 64s.
- **R6.** When a response carries `Retry-After`, the executor MUST sleep that duration instead of the
  computed backoff, clamped to 64s (`Retry-After: 3` sleeps 3s; `Retry-After: 3600` sleeps 64s). The 64s
  clamp is the deliberate choice per Core SDKs §9 (blazer clamps at 30s, `base/base.go`
  `parseRetryAfterSeconds`). A `Retry-After` is honored only on 408, 429 and 5xx responses; blazer treats a
  positive `Retry-After` on any status as retryable (`Action`, `e.retry > 0`), which this SDK narrows so a
  4xx stays permanent. —
  Verify: a mock-clock test for 3s, 3600s and an HTTP-date value, asserting the recorded sleep durations.
- **R7.** On an upload failure (401 on the upload token, 408, 5xx, broken pipe or reset, or a 400 whose
  message starts with `more than one upload using auth token`) the executor MUST discard the upload URL
  and call `b2_get_upload_url` / `b2_get_upload_part_url` (up to 5 attempts) and MUST NOT call
  `b2_authorize_account` in response. A 429, or any response carrying a positive `Retry-After`, instead
  sleeps and retries the same upload URL. Verified against blazer `base/base.go` `Action` and
  `MaxReuploads` (5 re-uploads for `b2_upload_file`/`b2_upload_part`); the `Retry-After`-before-status
  ordering is blazer's. A 401 from `b2_get_upload_url` itself follows the
  non-upload refresh path. — Verify: a mock-transport test fails an upload with 503 and asserts a new
  upload-URL call, zero authorize calls, and a different upload URL on the retry.
- **R8.** The executor MUST retry a single upload only when its body is replayable (`Bytes`, a slice, or a
  rewindable file range) and otherwise return a clear non-retryable error. Calls marked non-idempotent
  MUST be retried only on pre-transmission failures (DNS, connect, TLS handshake) or an explicit
  408/429/503, never after a read timeout, 500, 502 or 504 (outcome unknown). The idempotent set is
  blazer's `Idempotent` (`base/base.go`): `b2_authorize_account`, `b2_list_buckets`, `b2_list_keys`,
  `b2_list_file_names`, `b2_list_file_versions`, `b2_list_unfinished_large_files`, `b2_list_parts`,
  `b2_get_file_info`, `b2_download_file_by_id`, `b2_download_file_by_name`, `b2_get_upload_url`,
  `b2_get_upload_part_url`, `b2_get_download_authorization`, `b2_get_bucket_notification_rules`,
  `b2_set_bucket_notification_rules`, `b2_copy_part`, `b2_update_file_legal_hold`,
  `b2_update_file_retention`; uploads follow the upload rules (R7). Every other call, including
  `b2_create_key`, `b2_hide_file`, `b2_create_bucket`, `b2_update_bucket`, `b2_delete_*`,
  `b2_start_large_file`, `b2_cancel_large_file` and `b2_copy_file`, is non-idempotent; an unknown method
  defaults to non-idempotent. The one exception is `b2_finish_large_file` (R9, recommendation: blazer
  treats it as non-idempotent and has no reconciliation). — Verify: one test with a
  single-pass stream asserts exactly one attempt and the non-retryable error; one asserts zero retries of
  `b2_create_key` after a read timeout and one retry after a 429.
- **R9.** On a timeout from `b2_finish_large_file`, the SDK MUST retry once with the same file ID and
  ordered part SHA-1s. A successful retry confirms those parts. If the retry returns HTTP 400,
  the SDK MUST call `b2_get_file_info` and accept the result only when the file ID and byte length
  match, the action is `upload`, and content identity matches. A service-verified `contentSha1`
  matching the expected digest is sufficient. For a self-started ID with `contentSha1: "none"`, a
  matching `fileInfo.large_file_sha1` is also sufficient. For a resumed ID, start metadata can
  survive another writer replacing parts, so only the service-verified digest can confirm identity
  via file info. Metadata-only reconciliation reports whole-file verification as Unavailable. HTTP 404 or inconclusive identity MUST preserve the original timeout. Other lookup
  errors MUST propagate. An unresolved finish MUST NOT trigger cancellation or an unfinished-file
  ID annotation. An initial HTTP 500, 502, or 504 is ambiguous under R8. Return that error
  without a finish retry or cleanup. — Verify: `multipart_finish_gateway_errors_preserve_status_without_cleanup`,
  `multipart_finish_fresh_reconciles_with_start_digest_and_length`,
  `multipart_finish_resume_rejects_competing_bytes_with_matching_start_metadata`, and the finish
  lookup error tests.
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

- `Retry-After` above the cap: resolved — clamp to 64s, the deliberate Core SDKs §9 choice; blazer clamps
  at 30s (`base/base.go` `parseRetryAfterSeconds`), and the Go guide says 30s. (R6)
- Non-idempotent calls after a read timeout: resolved — not retried; only pre-transmission failures or an
  explicit 408/429/503; idempotent set copied from blazer `Idempotent` (`base/base.go`), which treats
  status 0/500/502/504 as outcome-unknown for the rest. (R8)
- Retry-After format: resolved — integer seconds as blazer; HTTP-date accepted as a recommendation. (R2)
- Jitter width and exact try counting: resolved — +/-10%, total tries 5/20; recommendation where blazer
  differs (+/-1%, 6/21 attempts). (R5)
- `b2_finish_large_file` reconciliation: resolved — implemented as R9, recommendation (blazer silent, unverified live). (R9)
- Upload 429: resolved — sleep and retry the same upload URL; new URL only for 401/408/5xx/transport and
  the `more than one upload` 400 (blazer `Action`). (R7)

## Areas of concern

1. Retrying a non-idempotent call (`b2_create_key`, `b2_hide_file`) can create a duplicate key or hide
   marker. Owner: Applied AI. Covered by R8 and the retry-module mutation gate.
2. The upload-versus-login rule is easy to invert; calling `b2_authorize_account` on an upload failure
   wastes a login and hides the real fault. Owner: Applied AI. Covered by R7.
3. Backoff and try-count arithmetic is off-by-one prone; a surviving mutant here silently changes SLAs.
   Owner: Applied AI. Covered by R5, R6 and R10.
