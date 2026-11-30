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

## What it does
Sets the legal hold of one file version to on or off through `b2_update_file_legal_hold` and returns the
resulting hold. While a hold is on, the version cannot be deleted or modified regardless of retention.

## What it does not do
No retention handling (that is `lock-per-file-retention`); no bypass of a hold (a legal hold is not
bypassable, see `lock-bypass-governance`); no upload-time hold (a `files-upload` option); no local
capability or bucket-lock preflight; no bulk or prefix-wide hold helper; no retry policy (that is
`foundation/errors-retries`).

## Limits & caveats
The bucket must have Object Lock enabled. A legal hold exists independently of retention: turning it off
does not end retention, and a retained file stays protected. Setting the same state twice is idempotent.
A key without read-legal-hold capability sees the field as unauthorized rather than on or off.

Sources: Go SDK usage guide, "Apply Object Lock and legal hold"; B2 Object Lock documentation.

## Requirements

- **R1.** `files().update_legal_hold(file_id, file_name, LegalHold)` MUST POST to
  `/b2api/v4/b2_update_file_legal_hold` with `fileName`, `fileId` and `legalHold`. — Verify:
  `update_legal_hold_request_body` asserts the exact JSON against a mock transport.
- **R2.** `LegalHold` MUST serialize to exactly `"on"` and `"off"` and carry an `Unknown(String)` catch-all
  that round-trips. — Verify: `legal_hold_wire_strings` and `legal_hold_unknown_roundtrip`.
- **R3.** The response MUST parse into `UpdatedLegalHold { file_id, file_name, legal_hold }`
  (`#[non_exhaustive]`). — Verify: `update_legal_hold_response_parsing` using a verbatim v4 fixture.
- **R4.** On read paths (file info, listing) a legal-hold value reported as unauthorized MUST map to
  `LegalHoldState::Unauthorized`, not to `On` or `Off`. — Verify: `legal_hold_unauthorized_not_off`.
- **R5.** The call MUST NOT modify or send retention fields. — Verify:
  `legal_hold_body_has_no_retention_fields`.
- **R6.** A 400 or 403 from B2 (Object Lock not enabled, missing capability) MUST surface as a classified
  `Error` with `b2_code`, status and `request_id`, `is_retryable() == false`. — Verify:
  `legal_hold_object_lock_disabled_error` using a mock 400 fixture.
- **R7.** Empty `file_name` or `file_id` MUST be rejected locally before any request. — Verify:
  `legal_hold_empty_identifiers_rejected`.
- **R8.** An expired token MUST be refreshed once through the shared authorized-request path. — Verify:
  `update_legal_hold_refreshes_expired_token`.
- **R9.** The public future MUST be `Send`. — Verify: `update_legal_hold_future_is_send`.

## Design (Rust, async)

`LegalHold` is an extensible enum in `core-types`; read paths use `LegalHoldState`
(`Known(LegalHold) | Unauthorized`). `files().update_legal_hold` builds a two-field request body, calls the
shared authorized JSON POST helper and deserializes the response. It sends no `bypassGovernance` flag
because a hold has none. Errors are mapped by the shared classifier in `foundation/errors-retries`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Object Lock bucket and capabilities, B2 authoritative | R6 |
| Independent of retention, not bypassable | R5, scope boundary |
| Async, v4, no new deps | R1, R9 |

## Open questions from the intent

- Unreadable hold representation: resolved, `LegalHoldState::Unauthorized`. (R4)

## Areas of concern

1. Conflating "unauthorized" with "off" could lead a caller to believe a protected file is unprotected (or
   the reverse). Owner: Applied AI. Covered by R4.
2. A held file cannot be deleted; callers must release the hold deliberately. The method docs say so.
   Owner: Applied AI.
