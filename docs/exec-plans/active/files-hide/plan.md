---
type: Plan
title: "Hiding and revealing files"
description: "Files, order of work and green condition for hide markers and reveal (marker removal)."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-hide/spec.md
---

# Plan: Hiding and revealing files (from intent.md and spec.md)
Wave: 3. Depends on foundation (Wave 0) and files-list. The delete-version endpoint is used internally for marker deletion; the public delete-version capability is built separately later in the wave.

## Files that change
- `src/files/` (`Files::hide`, `Files::reveal`, `Revealed` enum with `Removed` and `NotHidden`, hide-marker result type)
- `src/listing.rs` (consume only; reveal reads through the `files-list` version path and recognizes markers via `FileEntry::HideMarker`, no string comparison in this module)
- `tests/files_hide.rs`
- `tests/fixtures/v4/` (verbatim `b2_hide_file` response; version listings for: newest is hide marker, newest is upload, no versions, two stacked markers, a prefix-sharing neighbor name)
- `../rust-sdk-demo/src/capabilities/files_hide.rs`
- `.changes/unreleased/` (changie fragment)

## Order of work
1. Add fixtures and a failing `hide_sends_expected_body_and_parses_marker` (R1).
2. Implement `hide(bucket, name)`: one POST `b2_hide_file` with `bucketId` and `fileName`; return `fileId`, `fileName` (response value, else request name), `action: "hide"`, `uploadTimestamp` (R1). Tests: `hide_sends_expected_body_and_parses_marker`, `hide_issues_only_hide_call` (exactly one request) (R2).
3. Hiding a missing name surfaces the server's classified error (R8). Test: `hide_missing_name_error_classified`.
4. Implement `reveal(bucket, name)`: one bounded version read (`bucketId`, `prefix = name`, `startFileName = name`, `maxFileCount = 1`); match the exact name only; if the newest version is `FileEntry::HideMarker`, call `delete_version` on its `fileId` and `fileName` with no `bypassGovernance` (R3, R5). Tests: `reveal_deletes_newest_marker_only`, `reveal_exact_name_not_prefix`.
5. Newest version is an upload: send no delete and return `NotHidden` (R4). Name with no versions or a different first name: classified not-found, no delete (R11). Tests: `reveal_noop_when_newest_is_upload`, `reveal_absent_name_not_found`.
6. Remove one marker per call; with two stacked markers one remains (R6). Test: `reveal_removes_one_of_two_markers`.
7. A marker that vanished during deletion returns success for B2's HTTP 400 `file_not_present` (and 404 not-found where applicable), without treating other 400 errors as success. Test `reveal_tolerates_concurrent_removal` with a representative B2 error body.
8. Expired-token 401 refreshes once for hide and for each reveal operation (R9). Tests: `hide_refreshes_once_on_expired_token` and `reveal_refreshes_once_on_expired_token`, exercising both list and delete refresh paths.
9. Compile-time `assert_send` test inside `tokio::spawn`; `#[non_exhaustive]` on result types (R10).
10. Rustdoc stating plainly that hide is not delete (no data removed, storage still billed) and that repeat hide adds another marker; changie fragment; fill the demo stub.

## Risks
- Spec Area of concern 1: reveal is read-then-delete and races with writers; deleting an upload by mistake is data loss. The marker-only guard (R3, R4), exact-name match (R5) and delete-by-marker-ID (R7) are the defenses; never delete on a name match alone.
- Spec Area of concern 2: users equating hide with delete. Documentation must be explicit (rustdoc and demo output).
- Reveal must never pass the governance bypass flag.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `hide_sends_expected_body_and_parses_marker`, `hide_issues_only_hide_call`, `reveal_deletes_newest_marker_only`, `reveal_noop_when_newest_is_upload`, `reveal_exact_name_not_prefix`, `reveal_removes_one_of_two_markers`, `reveal_tolerates_concurrent_removal`, `hide_missing_name_error_classified`, `hide_refreshes_once_on_expired_token`, `reveal_absent_name_not_found`, plus the R10 `assert_send` test.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/files_hide.rs` filled; `cargo run` (simulator) reports `files-hide` PASS (not PENDING).

If not green after 3 attempts: file issue "files-hide: <blocker>", mark the stub Skipped with the issue link, continue.

## Simulator support (overrides the demo clause above)

The B2 endpoint(s) this capability uses return `501 unsupported_operation` in the in-crate simulator
(`client-simulator`), so a simulator-backed demo `PASS` is **not reachable**. The green condition for this
capability is therefore satisfied by the **unit tests above (MockTransport scripts the responses) + `make
verify`**. The demo stub `../rust-sdk-demo/src/capabilities/<mod>.rs` is implemented but returns
`Skipped("simulator does not implement this endpoint — covered by unit tests; run live to exercise end to end")`,
**not** `PASS` and **not** `PENDING`. A live (`B2_DEMO_MODE=live`) run exercises it end to end.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/files_hide.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("files-hide")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `files-hide` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.


## Reviewed endpoint details

The existing `Error::is_not_found` checks HTTP 404 only; it does not classify B2's `400
file_not_present` from `b2_delete_file_version`. Match that code and status explicitly for a
vanished marker, and preserve all other errors. The simulator-unsupported clause above takes
precedence over the earlier simulator PASS wording. Planned fixture paths are new files.
