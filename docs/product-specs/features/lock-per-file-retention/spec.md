---
type: Spec
title: "Per-file retention (Object Lock)"
description: "Numbered requirements and design for updating per-file retention mode and retain-until time."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/lock-per-file-retention/intent.md
---

# Spec: Per-file retention (Object Lock)
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `lock.per_file_retention`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: governance set, extension and clear with bypass, and HTTP 403
`access_denied` when shortening compliance retention. Pre-epoch validation also ran locally in
live mode.
[Demo evidence](../../live-verification.md#object-lock-and-notifications).

## What it does
Sets or updates the retention of one file version through `b2_update_file_retention`. Modes are
`governance` (protected, removable or shortenable only with the `bypassGovernance` capability and an
explicit bypass, see `lock-bypass-governance`) and `compliance` (never shortenable or removable). Retention
is addressed by `fileName` plus `fileId`. The response is parsed into the retention B2 now reports.

## What it does not do
No bucket default retention (that is `bucket-default-lock`); no legal hold (that is `lock-legal-hold`); no
bypass handling beyond forwarding the option `lock-bypass-governance` defines; no upload-time
retention (a `files-upload` option); no local capability or bucket-lock preflight; no retry policy (that is
`foundation/errors-retries`).

## Limits & caveats
The bucket must have Object Lock enabled, otherwise B2 rejects the call. The key needs the
`writeFileRetentions` capability (and `readFileRetentions` to read it back); B2 stays the authority. Extending
retention is always allowed; shortening or clearing governance needs the bypass option; compliance can only be
extended. The timestamp is milliseconds since the Unix epoch. The call sets absolute state, so repeating the
same request is in the shared idempotent retry set (blazer `base/base.go` `Idempotent`).

Sources: Go SDK usage guide, "Apply Object Lock and legal hold"; B2 Object Lock documentation; blazer
`docs/object-lock.md` and `b2/lock.go`.

## Requirements

- **R1.** `files().update_retention(file_id, file_name, Option<FileRetention>, UpdateRetentionOptions)` MUST
  POST to `/b2api/v4/b2_update_file_retention` with `fileId`, `fileName`, `fileRetention`
  `{ "mode", "retainUntilTimestamp" }` and `bypassGovernance`. `UpdateRetentionOptions::default()` means no
  bypass and sends `"bypassGovernance": false` (blazer always sends the field on this call). — Verify:
  `update_retention_request_body` asserts the exact JSON against a mock transport.
- **R2.** `RetentionMode` MUST serialize to the exact strings `governance` and `compliance` and carry an
  `Unknown(String)` catch-all that round-trips unrecognized modes on read without error. Passing `Unknown` to
  `update_retention` MUST fail locally with `ErrorKind::InvalidConfig` and send no request. — Verify:
  `retention_mode_wire_strings`, `retention_mode_unknown_roundtrip` and `unknown_mode_rejected_without_request`.
- **R3.** `retain_until` MUST be a `SystemTime`/`DateTime` converted to integer milliseconds since the Unix
  epoch, sent as a JSON number; a value before the epoch MUST be rejected locally as `ErrorKind::InvalidConfig`
  (local validation, exercised in the live-mode demo). — Verify:
  `retain_until_millis_conversion` and `retain_until_before_epoch_rejected`.
- **R4.** `None` (clear retention) MUST send `"fileRetention": {"mode": null, "retainUntilTimestamp": null}`
  (both keys present, as blazer's `FileRetention` zero value does). It sets `bypassGovernance` only when the
  options carry the bypass; clearing governance retention without it is sent as is and B2 refuses it, and
  compliance retention is never clearable. — Verify: `clear_retention_body_has_null_mode_and_timestamp` and
  `clear_retention_without_bypass_sends_false`.
- **R5.** The success response MUST be parsed into `UpdatedRetention { file_id, file_name, retention }`
  (`#[non_exhaustive]`), representing null as `FileRetentionState::Unset` and an unreadable envelope as `FileRetentionState::Unauthorized`. Blazer discards this response, so the shape is
  taken from the B2 API reference: the parser MUST accept `fileRetention` both as the flat
  `{ mode, retainUntilTimestamp }` object and as the read envelope `{ isClientAuthorizedToRead, value }`.
  — Verify: `update_retention_response_parsing` using a verbatim v4 fixture, plus
  `update_retention_response_envelope_shape`.
- **R6.** Read paths (file info, listing) MUST decode `fileRetention` into
  `FileRetentionState::{ Set(FileRetention), Unset, Unauthorized }`: `isClientAuthorizedToRead: false` maps to
  `Unauthorized`; an authorized `value` that is null or has a null `mode` maps to `Unset`. Blazer collapses
  both to "no retention" (`base/base.go` `fileLockFromResponse`); the three-way split is a Rust
  recommendation to avoid reading "unreadable" as "unprotected". — Verify:
  `retention_unauthorized_not_unset` and `retention_unset_from_null_value`.
- **R7.** A non-2xx response from B2 (for example Object Lock not enabled, compliance shortening, missing
  capability) MUST surface as a classified `Error` exposing `b2_code`, HTTP status and `request_id`, with
  `is_retryable() == false` for permanent 4xx refusals; expired-token refresh and transient 408/429/5xx follow the shared idempotent retry policy, without changing the request. — Verify:
  `compliance_shortening_error_classified` using a mock 400 fixture.
- **R8.** Empty `file_name` or `file_id` MUST be rejected locally before any request. — Verify:
  `empty_identifiers_rejected_without_request` (mock counts zero requests).
- **R9.** The call MUST route through the shared authorized-request path so an expired token is refreshed
  once (per `foundation/transport-auth`). — Verify: `update_retention_refreshes_expired_token`.
- **R10.** The public future MUST be `Send` and the types `Clone + Debug`. — Verify:
  `update_retention_future_is_send`.

## Design (Rust, async)

`FileRetention { mode: RetentionMode, retain_until: SystemTime }` lives in `core-types`; the wire form uses
`retainUntilTimestamp` in milliseconds; pre-epoch or values exceeding signed 64-bit milliseconds are rejected locally. `files().update_retention` builds the request, calls the shared
authorized JSON POST helper and deserializes the response. `UpdateRetentionOptions` is defined in
`lock-bypass-governance` and defaults to no bypass. Errors are mapped by the shared classifier in
`foundation/errors-retries`.

## Blazer parity (verified against /tmp/blazer-main)

- Verified: endpoint `b2_update_file_retention` under `/b2api/v4/` and body keys `fileId`, `fileName`,
  `fileRetention`, `bypassGovernance` (`internal/b2types/b2types.go` `UpdateFileRetentionRequest`,
  `base/base.go` `File.UpdateFileRetention`); `FileRetention` keys `mode` and `retainUntilTimestamp` are
  never omitted, so the zero value is null/null and removes retention (`b2types.go` `FileRetention`);
  mode strings `governance`/`compliance`, local rejection of any other mode, millisecond timestamp
  (`b2/lock.go`); governance shortening or removal needs bypass and the `bypassGovernance` capability,
  compliance can only be extended (`b2/lock.go` doc, `docs/object-lock.md`); `bypassGovernance` is always
  serialized on this call (`b2/lock_wire_test.go`, "want explicit false").
- Corrected: the earlier R4 said clearing must never set the bypass flag; clearing governance retention
  needs it when the caller opts in, so the flag follows the options, not the operation.
- Rust additions include the `UpdatedRetention` return value and pre-epoch validation, both exercised
  in live mode. The full three-way read state and idempotent retry remain offline coverage.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Bucket needs Object Lock, B2 authoritative | R7 (service error surfaced, no preflight) |
| Compliance never shortened | R4, R7 (service enforces, SDK never retries or rewrites) |
| Async, v4, no new deps | R1, R10 |
| Upload-time retention elsewhere | scope boundary, "What it does not do" |

Per-file retention uses an absolute timestamp. The SDK checks timestamp representability; B2 validates the accepted timestamp range and returns any service error. The documented 1–3,000-day range for default bucket retention is not imposed on this per-file API. See [b2_update_file_retention](https://www.backblaze.com/apidocs/b2-update-file-retention).

## Open questions from the intent

- `RetentionMode` catch-all: resolved, an `Unknown(String)` variant, read-only (rejected on write). Source:
  blazer `b2/lock.go`. (R2)
- Return value: `UpdatedRetention`. The [live verification](../../live-verification.md#object-lock-and-notifications) run checked the returned identity and governance state. (R5)
- Bypass flag location: resolved, `UpdateRetentionOptions` from `lock-bypass-governance`. (R1, R4)
- Unreadable retention: resolved, `FileRetentionState::Unauthorized`. (R6)

## Areas of concern

1. Compliance retention is irreversible; a wrong mode or timestamp cannot be undone. The SDK documents this
   on the method and never defaults a mode. Owner: Applied AI. Covered by R2, R3.
2. Timestamp unit mix-ups (seconds versus milliseconds) silently set a retention in 1970. Owner: Applied AI.
   Covered by R3.
3. Reading an unauthorized retention as "none" could make a protected file look unprotected. Owner: Applied
   AI. Covered by R6.
