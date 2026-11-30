---
type: Intent
title: "Errors and retries (foundation)"
description: "The public Error type and the operation-level retry executor: classification, backoff, Retry-After, upload-URL renewal, idempotency and finish reconciliation."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Errors and retries (foundation)
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

Foundation module, not one of the 34 capabilities: every feature returns this `Error` and runs its calls
through this retry executor. Re-authorization on an expired token is owned by `foundation/transport-auth`;
this module decides when and how long to retry, and what to do on an upload failure.

## Problem
B2 fails in ways that need different reactions: a 401 needs a new session, a 503 on an upload needs a new
upload URL (not a login), a 429 carries a `Retry-After`, and a timed-out `b2_finish_large_file` may have
already succeeded. If each feature classifies status codes and sleeps on its own, retry counts, backoff and
the upload-versus-login rule drift apart, and callers cannot tell a retryable failure from a permanent one.
The Go SDK centralizes this in its retry helpers and error type; the Rust SDK needs one error type and one
executor before any feature is written.

## Proposed outcome
A single public `Error` that is small (boxed inner, at most 16 bytes), carries the HTTP status, the B2
error code, the request ID and any `Retry-After`, exposes `is_retryable()`, and preserves the underlying
cause through `source()`. An operation-level retry executor applies the Core SDKs defaults: retry on 408,
429, 500, 502, 503, 504 and network failures, 5 tries for API calls and 20 for transfers, exponential
backoff from 1s to a 64s cap with jitter, and `Retry-After` obeyed up to 64s. On an upload failure it
fetches a fresh upload URL instead of logging in again, retries only replayable bodies and idempotent
calls, and reconciles `b2_finish_large_file` through `b2_get_file_info`.

## Affected users and APIs
- Every user of the SDK: this is the error they match on and the retry behavior they get by default.
- Every feature module: each declares its calls' idempotency and upload-versus-API class.
- B2 error JSON (`status`, `code`, `message`), the `Retry-After` and `X-Bz-Request-Id` headers,
  `b2_get_upload_url`, `b2_get_upload_part_url`, `b2_finish_large_file`, `b2_get_file_info`.

## Constraints
- `size_of::<Error>() <= 16`; `ErrorKind` is `#[non_exhaustive]` so adding a kind is not a breaking change.
- No `anyhow` in public signatures; `reqwest::Error` is not part of the public API but stays reachable
  through `source()`.
- Credentials never appear in an error string, `Debug` or `Display` (see `foundation/transport-auth`).
- Retry timing is testable without real sleeping, through an injectable clock.
- Defaults follow the Core SDKs page §9; where the external research differs, the Core SDKs page wins.

## Open questions
- Whether `Retry-After` above the 64s cap is clamped or fails fast. Resolved: clamp to 64s, the deliberate
  Core SDKs §9 choice (blazer clamps at 30s, `base/base.go` `parseRetryAfterSeconds`); spec R6.
- Whether non-idempotent calls (`b2_create_key`, `b2_hide_file`, and every call outside blazer's
  `Idempotent` set in `base/base.go`) are retried after a read timeout. Resolved: no, only on
  pre-transmission failure or an explicit 408/429/503; spec R8.
