---
type: Plan
title: "Deleting a file version"
description: "Files, order of work and green condition for permanent single-version deletion with opt-in governance bypass."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-delete-version/spec.md
---

# Plan: Deleting a file version (from intent.md and spec.md)
Wave: 3. Depends on: foundation (Wave 0).

## Files that change
- `src/files/` (`FilesClient::delete_version`, `DeleteVersionOptions` builder)
- `src/error.rs` (`is_lock_refusal` accessor classifying 401 `access_denied` for this operation; also extend `is_not_found` to recognize B2 HTTP 400 `file_not_present`)
- `src/retry.rs` (only to ensure a 401 `access_denied` is neither refreshed nor retried; the shared refresh gate excludes `access_denied` and `unauthorized`)
- `src/types/` (`FileId` rejecting empty values at construction; empty names rejected by the method)
- `tests/files_delete_version.rs`
- `tests/files_delete_version.rs` uses synthetic success and scripted error responses; compliance/legal-hold codes need human confirmation (#51)
- `../rust-sdk-demo/src/capabilities/files_delete_version.rs`
- `.changes/unreleased/` (changie fragment)

## Order of work
1. Add fixtures and a failing `delete_sends_name_and_id` against a synthetic response (R1).
2. Implement `delete_version(id, name, options)`: POST `b2_delete_file_version` with `fileName` and `fileId`, returning the deleted `fileId` and `fileName` (R1).
3. `DeleteVersionOptions` `#[non_exhaustive]` builder with `with_bypass_governance(BypassGovernance)` omitted by default; omit `bypassGovernance` unless set (R2). Test: `bypass_off_by_default_on_when_set` (both bodies).
4. Reject an empty `fileName` or `fileId` locally with zero requests (R6). Test: `empty_name_or_id_rejected_sends_nothing`.
5. Classify 401 `access_denied` as a lock refusal: no token refresh, no retry, mock records one request (R3). Test: `governance_refusal_classified_not_retried`.
6. Compliance or legal-hold refusal with bypass set surfaces as the server's classified error and the request is never altered (R4); a bypass without the capability surfaces the authorization error unchanged, not retried or refreshed (R5). Tests: `compliance_refusal_with_bypass_surfaced` (scripted fixture, the code is UNVERIFIED by blazer, say so in the test comment), `bypass_without_capability_surfaces_unauthorized`.
7. B2 HTTP 400 `file_not_present` on a missing version is classified as not found, never success (R7). Test: `delete_missing_version_not_found`.
8. Expired-token 401 refreshes once and retries; the shared non-idempotent policy retries 408/429/503 and pre-transmission failures, but not 500/502/504 or unknown-outcome timeouts; a repeated delete yields classified not-found (R8). Tests: `delete_refreshes_once_on_expired_token`, `delete_retry_after_503_then_not_found`.
9. Public-API surface test (`cargo public-api` snapshot, or an equivalent check if the tool is unavailable, report which) asserts no multi-version delete helper exists (R9); compile-time `assert_send` test inside `tokio::spawn` (R10).
10. Rustdoc stating deletion is permanent and that compliance retention and legal hold cannot be bypassed; changie fragment; fill the demo stub. Note for `files-hide`: its `reveal` calls this method without bypass.

## Risks
- Spec Area of concern 1: irreversible deletion. No implicit bypass, no bulk helper; R2 and R9 tests are the guard. Do not add convenience wrappers.
- Spec Area of concern 2: retrying a lock refusal wastes calls and masks the cause; R3 and R4 assert a single request.
- Compliance and legal-hold refusal codes are unverified live; the test uses a scripted fixture only and must not be presented as live evidence.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `delete_sends_name_and_id`, `bypass_off_by_default_on_when_set`, `governance_refusal_classified_not_retried`, `compliance_refusal_with_bypass_surfaced`, `bypass_without_capability_surfaces_unauthorized`, `empty_name_or_id_rejected_sends_nothing`, `delete_missing_version_not_found`, `delete_refreshes_once_on_expired_token`, `delete_retry_after_503_then_not_found`, the R9 public-API surface test, plus the R10 `assert_send` test.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/files_delete_version.rs` filled; `cargo run` (simulator) reports `files-delete-version` PASS (not PENDING).

If not green after 3 attempts: file issue "files-delete-version: <blocker>", mark the stub Skipped with the issue link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/files_delete_version.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("files-delete-version")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `files-delete-version` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
