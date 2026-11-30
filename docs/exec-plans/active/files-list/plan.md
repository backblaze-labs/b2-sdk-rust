---
type: Plan
title: "Listing file names and versions"
description: "Files, order of work and green condition for the lazy file-name and file-version paginators."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-list/spec.md
---

# Plan: Listing file names and versions (from intent.md and spec.md)
Wave: 1. Depends on: foundation (Wave 0).

## Files that change
- `src/listing.rs` (private `paginate` helper parameterized by endpoint and cursor shape; lazy unfold state of cursor plus buffered page)
- `src/files/` (`Files::list_names`, `Files::list_versions`, `ListOptions` builder, `FileEntry` enum)
- `src/types/` (only wire structs missing from `core-types`)
- `tests/files_list.rs`
- `tests/fixtures/v4/` (verbatim `b2_list_file_names` and `b2_list_file_versions` pages, including folder entries, a hide marker, an `action: "start"` entry and an unknown action)
- `../rust-sdk-demo/src/capabilities/files_list.rs`
- `.changes/unreleased/` (changie fragment)

## Order of work
1. Add fixtures and a failing `list_names_request_and_order` (R1).
2. Implement `FileEntry` with `File`, `HideMarker`, `Started`, `Folder` (no file ID, `uploadTimestamp` 0) and `Unknown` variants; mapping `upload`/`copy` to `File`, `hide` to `HideMarker`, `start` to `Started` (R6, R7). Tests: `delimiter_yields_folder_entries`, `versions_expose_hide_and_unknown_action`.
3. Implement `paginate` as a lazy stream: fetch only when the buffer is empty and the cursor is not exhausted; stop only on a null or empty cursor, never on a short or empty page (R3, R4). Tests: `short_page_does_not_stop` (pages of 3, 1, 2, then null: 6 items, 4 requests), `stream_is_lazy_and_drop_stops`.
4. `list_versions` follows both `nextFileName` and `nextFileId`, sent back as `startFileName` and `startFileId` (R2). Test: `list_versions_follows_both_cursor_fields`.
5. Page size: default 1,000, overridable, clamp above 10,000 to 10,000, zero rejected locally (R5). Test: `default_page_size_1000_and_zero_rejected`.
6. Error handling: a mid-stream error yields one `Err` then the stream ends without restarting (R8); an empty page returning the same cursor sent yields one `Err` and ends (R11); a 401 expired token refreshes once through the shared gate and resumes from the same cursor (R9). Tests: `error_item_then_end`, `non_advancing_empty_page_errors`, `refresh_mid_listing_resumes_cursor`.
7. Compile-time `assert_send` test inside `tokio::spawn`; `#[non_exhaustive]` on entry types (R10).
8. Expose the `paginate` helper in a form `keys-crud` can reuse for `b2_list_keys` without cross-module dependencies (feature modules must not depend on each other; the helper lives in `src/listing.rs`).
9. Rustdoc (state that `list_names` omits names whose newest version is a hide marker); changie fragment; fill the demo stub.

## Risks
- Spec Area of concern 1: a short-page termination bug silently truncates listings and is invisible in small tests. R3 uses a deliberately uneven page sequence; keep it and run the surviving-mutant gate on the termination condition.
- Spec Area of concern 2: the two endpoints have different cursor shapes; mixing them repeats or skips entries (R2).
- Folder entries must never reach a delete (they are virtual); the type distinction in R6 is the guard.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `list_names_request_and_order`, `list_versions_follows_both_cursor_fields`, `short_page_does_not_stop`, `stream_is_lazy_and_drop_stops`, `default_page_size_1000_and_zero_rejected`, `delimiter_yields_folder_entries`, `versions_expose_hide_and_unknown_action`, `error_item_then_end`, `refresh_mid_listing_resumes_cursor`, `non_advancing_empty_page_errors`, plus the R10 `assert_send` test.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/files_list.rs` filled; `cargo run` (simulator) reports `files-list` PASS (not PENDING).

If not green after 3 attempts: file issue "files-list: <blocker>", mark the stub Skipped with the issue link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/files_list.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("files-list")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `files-list` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
