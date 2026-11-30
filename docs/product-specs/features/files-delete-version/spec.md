---
type: Spec
title: "Deleting a file version"
description: "Numbered requirements and design for b2_delete_file_version with explicit governance bypass and clear lock-refusal errors."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-delete-version/intent.md
---

# Spec: Deleting a file version
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `files.delete_version`.

## What it does
Permanently deletes exactly one file version through `b2_delete_file_version`, identified by `fileName`
and `fileId`. An opt-in `bypass_governance` flag sends `bypassGovernance: true` so a governance-retained
version can be deleted by a key holding the `bypassGovernance` capability. Returns the deleted `fileId`
and `fileName`.

## What it does not do
No hiding (that is `files-hide`); no bulk delete, delete-by-prefix or delete-all helper; no cancelling of
unfinished large uploads (large-upload capabilities); no retention or legal-hold changes
(`lock-per-file-retention`, `lock-legal-hold`); no bypass of compliance retention or legal hold; no
capability preflight (B2 decides); no retry policy (`foundation/errors-retries`).

## Limits & caveats
Deletion is permanent and cannot be undone. `bypassGovernance` defaults to false and is sent only when set.
It applies to governance retention only: a version under compliance retention, or with legal hold on, is
refused by B2 even with the flag, and the SDK MUST report that refusal rather than retry. A key without the
`bypassGovernance` capability gets a `unauthorized`-class error when the flag is set. Prefix cleanup is the
caller's loop: enumerate versions with `files-list`, skip `Folder` entries (virtual, not stored), and delete
only versions the application owns. Deleting a version that is already gone returns the server's not-found
error, surfaced as classified, not hidden. See `lock-bypass-governance` for the capability and rules.
Mirrors Go `Object.Delete` with `b2.BypassGovernance()`.

## Requirements

- **R1.** `delete_version(name, id, options)` MUST send `b2_delete_file_version` with `fileName` and
  `fileId` and return the deleted `fileId` and `fileName`. — Verify: `delete_sends_name_and_id` against a
  verbatim v4 fixture.
- **R2.** `bypassGovernance` MUST be omitted by default and sent as `true` only when the caller opts in.
  — Verify: `bypass_off_by_default_on_when_set` asserts both request bodies.
- **R3.** A governance-retained version deleted without bypass MUST return a distinct classified
  lock-refusal error (HTTP 400/403 per server code) and MUST NOT be retried. — Verify:
  `governance_refusal_classified_not_retried` (mock records one request).
- **R4.** A compliance-retained or legal-hold version MUST return the same lock-refusal class even with
  bypass set, and the SDK MUST NOT alter the request to try another way. — Verify:
  `compliance_refusal_with_bypass_surfaced`.
- **R5.** Setting bypass with a key lacking `bypassGovernance` MUST surface the server's authorization
  error unchanged. — Verify: `bypass_without_capability_surfaces_unauthorized`.
- **R6.** An empty `fileName` or `fileId` MUST fail locally with a validation error and send no request.
  — Verify: `empty_name_or_id_rejected_sends_nothing`.
- **R7.** Deleting a non-existent version MUST return a classified not-found error, not success. —
  Verify: `delete_missing_version_not_found`.
- **R8.** An expired-token 401 MUST refresh once through the shared gate and retry the delete; a 5xx
  retry MUST be idempotent-safe because a repeated delete yields not-found rather than a second
  deletion. — Verify: `delete_refreshes_once_on_expired_token` and `delete_retry_after_503_then_not_found`.
- **R9.** The API MUST NOT expose any helper that deletes more than one version per call. — Verify:
  a public-API surface test (`cargo public-api` snapshot) asserts only `delete_version` exists.
- **R10.** Futures MUST be `Send` and options `#[non_exhaustive]`. — Verify: compile-time `assert_send`
  test inside `tokio::spawn`.

## Design

`Files::delete_version(FileName, FileId, DeleteOptions)` is one POST over the authorized session.
`DeleteOptions` is a `#[non_exhaustive]` builder with `bypass_governance(bool)`, defaulting to false;
`FileName`/`FileId` come from `core-types` and reject empty values at construction. The error classifier
from `foundation/errors-retries` maps the lock refusal to a dedicated accessor (`is_lock_refusal`) so
callers and the retry executor can distinguish it from transient failures. `files-hide`'s reveal reuses
this method on a marker without bypass.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Permanent and per version | R1, R9 |
| Bypass explicit, off by default | R2 |
| Compliance and legal hold never bypassable | R4 |
| No bulk helper | R9 |
| Offline unit-testable | all requirements via the `HttpTransport` mock |

## Open questions from the intent

- Input shape: resolved — a `FileName` plus `FileId` pair; handle types are not required. (R1, R6)
- Already-deleted version: resolved — classified not-found error. (R7)

## Areas of concern

1. Irreversible deletion: a wrong ID is data loss, so there is no implicit bypass and no bulk helper.
   Owner: Applied AI / security reviewer. Covered by R2 and R9.
2. Retrying a lock refusal wastes calls and can mask the real cause. Owner: Applied AI. Covered by R3 and
   R4.
