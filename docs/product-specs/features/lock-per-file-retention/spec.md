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

## What it does
Sets or updates the retention of one file version through `b2_update_file_retention`. Modes are
`governance` (protected, removable or shortenable only with the `bypassGovernance` capability and an
explicit bypass, see `lock-bypass-governance`) and `compliance` (never shortenable or removable). Retention
is addressed by `fileName` plus `fileId`. The response is parsed into the retention B2 now holds.

## What it does not do
No bucket default retention (that is `bucket-default-lock`); no legal hold (that is `lock-legal-hold`); no
bypass request flag handling beyond forwarding what `lock-bypass-governance` defines; no upload-time
retention (a `files-upload` option); no local capability or bucket-lock preflight; no retry policy (that is
`foundation/errors-retries`).

## Limits & caveats
The bucket must have Object Lock enabled, otherwise B2 rejects the call. Extending retention is always
allowed; shortening or clearing governance needs bypass; compliance can only be extended. The timestamp is
milliseconds since the Unix epoch. Setting the same retention again is idempotent and safe to retry.

Sources: Go SDK usage guide, "Apply Object Lock and legal hold"; B2 Object Lock documentation.

## Requirements

- **R1.** `files().update_retention(file_id, file_name, Option<FileRetention>)` MUST POST to
  `/b2api/v4/b2_update_file_retention` with `fileName`, `fileId` and `fileRetention`
  `{ "mode", "retainUntilTimestamp" }`. — Verify: `update_retention_request_body` asserts the exact JSON
  against a mock transport.
- **R2.** `RetentionMode` MUST serialize to the exact strings `governance` and `compliance` and carry an
  `Unknown(String)` catch-all that round-trips unrecognized modes without error. — Verify:
  `retention_mode_wire_strings` and `retention_mode_unknown_roundtrip`.
- **R3.** `retain_until` MUST be a `SystemTime`/`DateTime` converted to integer milliseconds since the Unix
  epoch; a value before the epoch MUST be rejected locally as `InvalidArgument`. — Verify:
  `retain_until_millis_conversion` and `retain_until_before_epoch_rejected`.
- **R4.** `None` (clear retention) MUST send `"fileRetention": {"mode": null, "retainUntilTimestamp": null}`
  and MUST NOT set the bypass flag; clearing is a governance-only operation that B2 enforces. — Verify:
  `clear_retention_body_has_null_mode_and_no_bypass`.
- **R5.** The success response MUST be parsed into `UpdatedRetention { file_id, file_name, retention }`
  (`#[non_exhaustive]`), preserving a returned null retention as `None`. — Verify:
  `update_retention_response_parsing` using a verbatim v4 fixture.
- **R6.** A 400 or 403 from B2 (for example Object Lock not enabled, compliance shortening, missing
  capability) MUST surface as a classified `Error` exposing `b2_code`, HTTP status and `request_id`, with
  `is_retryable() == false`; the SDK MUST NOT retry or alter the request. — Verify:
  `compliance_shortening_error_classified` using a mock 400 fixture.
- **R7.** Empty `file_name` or `file_id` MUST be rejected locally before any request. — Verify:
  `empty_identifiers_rejected_without_request` (mock counts zero requests).
- **R8.** The call MUST route through the shared authorized-request path so an expired token is refreshed
  once (per `foundation/transport-auth`). — Verify: `update_retention_refreshes_expired_token`.
- **R9.** The public future MUST be `Send` and the types `Clone + Debug`. — Verify:
  `update_retention_future_is_send`.

## Design (Rust, async)

`FileRetention { mode: RetentionMode, retain_until: DateTime }` lives in `core-types`; the wire form uses
`retainUntilTimestamp` in milliseconds. `files().update_retention` builds the request, calls the shared
authorized JSON POST helper and deserializes the response. The `bypassGovernance` flag is a separate
optional argument defined in `lock-bypass-governance`; this function accepts it through the same request
struct but defaults it to false. Errors are mapped by the shared classifier in `foundation/errors-retries`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Bucket needs Object Lock, B2 authoritative | R6 (service error surfaced, no preflight) |
| Compliance never shortened | R6 (service enforces, SDK never retries or rewrites) |
| Async, v4, no new deps | R1, R9 |
| Upload-time retention elsewhere | scope boundary, "What it does not do" |

## Open questions from the intent

- `RetentionMode` catch-all: resolved, an `Unknown(String)` variant. (R2)

## Areas of concern

1. Compliance retention is irreversible; a wrong mode or timestamp cannot be undone. The SDK documents this
   on the method and never defaults a mode. Owner: Applied AI. Covered by R2, R3.
2. Timestamp unit mix-ups (seconds versus milliseconds) silently set a retention in 1970. Owner: Applied AI.
   Covered by R3.
