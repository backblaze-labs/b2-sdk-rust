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

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: repeat deletion is classified as not found, and deletion returns the
intended version identity. Empty-name and empty-ID checks ran locally in live mode. Object Lock
results are recorded in R3–R5.
[Demo evidence](../../live-verification.md#files-and-native-urls).

## What it does
Permanently deletes exactly one file version through `b2_delete_file_version`, identified by `fileName`
and `fileId`. An opt-in `bypass_governance` flag sends `bypassGovernance: true` so a governance-retained
version can be deleted by a key holding the `bypassGovernance` capability. Returns the deleted `fileId`
and `fileName` from the response (blazer discards the body and returns only the error, so returning them is
a recommendation consistent with the API).

## What it does not do
No hiding (that is `files-hide`); no bulk delete, delete-by-prefix or delete-all helper; no cancelling of
unfinished large uploads (large-upload capabilities); no retention or legal-hold changes
(`lock-per-file-retention`, `lock-legal-hold`); no bypass of compliance retention or legal hold; no
capability preflight (B2 decides); no retry policy (`foundation/errors-retries`).

## Limits & caveats
Deletion is permanent and cannot be undone. `bypassGovernance` defaults to false and is sent only when set.
It applies to governance retention only: a version under compliance retention, or with legal hold on, is
refused by B2 even with the flag, and the SDK MUST report that refusal rather than retry. The [live verification](../../live-verification.md#object-lock-and-notifications) run observed HTTP 401 `access_denied` for a governance-retained version without
bypass, a compliance-retained version with bypass, and an actively held version with and without bypass.
The exact refusal code for a key lacking `bypassGovernance` remains unverified live. The SDK preserves
the service error. A 401 `access_denied` or `unauthorized` does not trigger token refresh. Prefix cleanup is the
caller's loop: enumerate versions with `files-list`, skip `Folder` entries (virtual, not stored), and delete
only versions the application owns. Deleting a version that is already gone returns the server's not-found
error. The live version-delete checks verified that a repeat deletion is classified as not found. See `lock-bypass-governance` for the capability and rules.
Mirrors Go `Object.Delete` with `b2.BypassGovernance()` and `base.File.DeleteFileVersion(ctx, bypass)`; the
wire field is `bypassGovernance`, omitted when false (blazer `omitempty`).

## Requirements

- **R1.** `delete_version(id, name, options)` MUST send `b2_delete_file_version` with `fileName` and
  `fileId` and return the deleted `fileId` and `fileName`. — Verify: `delete_sends_name_and_id` against a
  synthetic v4-shaped response.
- **R2.** `bypassGovernance` MUST be omitted by default and sent as `true` only when the caller opts in.
  — Verify: `bypass_off_by_default_on_when_set` asserts both request bodies.
- **R3.** A governance-retained version deleted without bypass MUST return a distinct classified
  lock-refusal error (HTTP 401, code `access_denied`, per blazer's live check; not a 400/403) that MUST NOT
  trigger a token refresh and MUST NOT be retried. — Verify:
  `governance_refusal_classified_not_retried` (mock records one request).
- **R4.** A compliance-retained or legal-hold version refused by B2 MUST be surfaced as the server's
  classified error even with bypass set, and the SDK MUST NOT alter the request to try another way. The
  [live verification](../../live-verification.md#object-lock-and-notifications) run (#51) observed HTTP 401 `access_denied` for both cases.
  — Verify: the live checks compare SDK and raw responses. `compliance_refusal_with_bypass_surfaced`
  separately checks propagation of a scripted HTTP 403 response.
- **R5.** Setting bypass with a key lacking `bypassGovernance` MUST surface the server's authorization
  error unchanged (the missing-capability code is unverified live; this refusal is neither retried nor refreshed). — Verify: `bypass_without_capability_surfaces_unauthorized`.
- **R6.** An empty `fileName` or `fileId` MUST fail locally with a validation error and send no request
  (local validation, exercised in live mode).
  — Verify: `empty_name_or_id_rejected_sends_nothing`.
- **R7.** Deleting a non-existent version MUST return a classified not-found error, not success. —
  Verify: `delete_missing_version_not_found`.
- **R8.** An expired-token 401 (code `expired_auth_token`/`bad_auth_token`, never `access_denied`)
  MUST refresh once through the shared gate and retry the delete. The shared non-idempotent policy
  retries 408, 429, 503 and pre-transmission failures, but not 500, 502, 504 or unknown-outcome
  timeouts. A retry that finds the version already deleted surfaces B2 HTTP 400 `file_not_present`
  as not found ([B2 delete API](https://www.backblaze.com/apidocs/b2-delete-file-version)). — Verify: `delete_refreshes_once_on_expired_token` and `delete_retry_after_503_then_not_found`.
- **R9.** The API MUST NOT expose any helper that deletes more than one version per call. — Verify:
  a public-API surface test (`cargo public-api` snapshot) asserts no multi-version delete helper exists.
- **R10.** Futures MUST be `Send` and options `#[non_exhaustive]`. — Verify: compile-time `assert_send`
  test inside `tokio::spawn`.

## Design

`FilesClient::delete_version(&FileId, &str, DeleteVersionOptions)` sends one POST over the authorized session.
`DeleteVersionOptions` is a `#[non_exhaustive]` builder whose `with_bypass_governance(BypassGovernance)`
explicitly opts in; the default omits the flag. The typed marker makes destructive bypass conspicuous;
Python uses a bool. `FileId` rejects an empty ID at construction, and the method rejects an empty name. The error classifier
from `foundation/errors-retries` maps a 401 `access_denied` from this operation to a dedicated accessor
(`is_lock_refusal`, a recommendation; blazer has none) so callers and the retry executor can distinguish it
from transient failures and from an expired token. Nonempty names are passed to B2 for any further validation. The accessor cannot tell a retention refusal from a
missing capability; callers needing that read the preserved server message. `files-hide`'s reveal reuses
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

- Input shape: resolved — a non-empty name plus a `FileId` pair; handle types are not required. (R1, R6)
- Already-deleted version: classified not-found error, verified live. (R7)
- Lock refusal status: the live deletion cases returned HTTP 401 `access_denied`. (R3, R4)

## Areas of concern

1. Irreversible deletion: a wrong ID is data loss, so there is no implicit bypass and no bulk helper.
   Owner: Applied AI / security reviewer. Covered by R2 and R9.
2. Retrying a lock refusal wastes calls and can mask the real cause. Owner: Applied AI. Covered by R3 and
   R4.
