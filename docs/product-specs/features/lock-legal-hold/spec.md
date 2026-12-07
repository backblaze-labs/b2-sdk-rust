---
type: Spec
title: "Per-file legal hold (Object Lock)"
description: "Numbered requirements and design for toggling a per-file legal hold."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/lock-legal-hold/intent.md
---

# Spec: Per-file legal hold (Object Lock)
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `lock.legal_hold`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: set, read and release. Deleting a held version without bypass
returned HTTP 401 `access_denied`. The unreadable-hold variant remains unverified live.
[Demo evidence](../../live-verification.md#object-lock-and-notifications).

## What it does
Sets the legal hold of one file version to on or off through `b2_update_file_legal_hold` and returns the
resulting hold. While a hold is on, the version cannot be deleted or modified regardless of retention.

## What it does not do
No retention handling (that is `lock-per-file-retention`); no bypass of a hold (a legal hold is not
bypassable, see `lock-bypass-governance`); no upload-time hold (a `files-upload` option); no local
capability or bucket-lock preflight; no bulk or prefix-wide hold helper; no retry policy (that is
`foundation/errors-retries`).

## Limits & caveats
The bucket must have Object Lock enabled; the key needs `writeFileLegalHolds` (and `readFileLegalHolds` to
read the state). A legal hold exists independently of retention: turning it off does not end retention, and
a retained file stays protected. Setting the same state twice sets the same absolute state; this endpoint is in the shared idempotent retry set. A key without read capability sees the field as unauthorized rather than on or off.

Sources: Go SDK usage guide, "Apply Object Lock and legal hold"; B2 Object Lock documentation; blazer
`b2/lock.go`, `docs/object-lock.md`.

## Requirements

- **R1.** `files().update_legal_hold(file_id, file_name, LegalHold)` MUST POST to
  `/b2api/v4/b2_update_file_legal_hold` with exactly `fileId`, `fileName` and `legalHold`. — Verify:
  `update_legal_hold_request_body` asserts the exact JSON against a mock transport.
- **R2.** `LegalHold` MUST serialize to exactly `"on"` and `"off"` and carry an `Unknown(String)` catch-all
  that round-trips on read. Passing `Unknown` to `update_legal_hold` MUST fail locally with
  `ErrorKind::InvalidConfig` and send no request (blazer rejects any value other than on/off). — Verify:
  `legal_hold_wire_strings`, `legal_hold_unknown_roundtrip` and `legal_hold_unknown_rejected_without_request`.
- **R3.** `UpdatedLegalHold { file_id, file_name, legal_hold: LegalHold }` parses the bare string
  documented by the [B2 update API](https://www.backblaze.com/apidocs/b2-update-file-legal-hold).
  The synthetic response is assembled from that schema; it is not a recorded live fixture.
- **R4.** Keep `FileInfo.legal_hold` unchanged and add `legal_hold_state()` accessors on `FileInfo`
  and `FileVersion`, returning `Result<Option<LegalHoldState>, Error>`. The version gains a boxed
  optional raw envelope. Absent is `None`, unauthorized is `Unauthorized`, authorized null is `Unset`,
  and a string is `Known`; unreadable is never interpreted as off or unset.
- **R5.** The call MUST NOT modify or send retention fields or `bypassGovernance`. — Verify:
  `legal_hold_body_has_no_retention_fields`.
- **R6.** A non-2xx response from B2 (Object Lock not enabled, missing capability) MUST surface as a
  classified `Error` with `b2_code`, status and `request_id`, `is_retryable() == false` for permanent 400, 401 permission refusals, 403, and 405; 408/429 and transient server failures follow the shared retry policy. — Verify:
  `legal_hold_object_lock_disabled_error` using a mock 400 fixture.
- **R7.** An empty `file_name` MUST be rejected locally before any request; `&FileId` already guarantees a nonempty ID. — Verify:
  `legal_hold_empty_identifiers_rejected`.
- **R8.** An expired token MUST be refreshed once through the shared authorized-request path. — Verify:
  `update_legal_hold_refreshes_expired_token`.
- **R9.** The public future MUST be `Send`. — Verify: `update_legal_hold_future_is_send`.

## Design (Rust, async)

`LegalHold` is an extensible enum in `core-types`; read paths use `LegalHoldState`
(`Known(LegalHold) | Unset | Unauthorized`). `files().update_legal_hold(&FileId, &str, LegalHold)` builds a three-field request body,
calls the shared authorized JSON POST helper and deserializes the response. It sends no `bypassGovernance`
flag because a hold has none. Errors are mapped by the shared classifier in `foundation/errors-retries`.

## Blazer parity (verified against /tmp/blazer-main)

- Verified: endpoint and body keys `fileId`, `fileName`, `legalHold` (`internal/b2types/b2types.go`
  `UpdateFileLegalHoldRequest`; `base/base.go` `File.UpdateFileLegalHold`); values `"on"`/`"off"` and local
  rejection of anything else (`b2/lock.go` `LegalHold`, `validate(false)`); the read envelope
  `{ isClientAuthorizedToRead, value }` (`b2types.go` `LegalHoldResponse`); no bypass on a hold
  (`b2/lock.go`, `docs/object-lock.md`).
- The `UpdatedLegalHold` return value was exercised live. The `Unset`/`Unauthorized` split is a Rust API choice; its unauthorized branch remains unverified live.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Object Lock bucket and capabilities, B2 authoritative | R6 |
| Independent of retention, not bypassable | R5, scope boundary |
| Async, v4, no new deps | R1, R9 |

## Open questions from the intent

- Unreadable hold representation: resolved, `LegalHoldState::Unauthorized` plus `Unset`. (R4)
- Writing an unknown hold value: resolved, rejected locally. (R2)
- Return value: `UpdatedLegalHold`. The [live verification](../../live-verification.md#object-lock-and-notifications) run checked the
  returned version ID and hold state. (R3)

## Areas of concern

1. Conflating "unauthorized" with "off" could lead a caller to believe a protected file is unprotected (or
   the reverse). Owner: Applied AI. Covered by R4.
2. A held file cannot be deleted; callers must release the hold deliberately. The method docs say so.
   Owner: Applied AI.
