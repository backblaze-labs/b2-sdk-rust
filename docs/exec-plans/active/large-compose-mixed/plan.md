---
type: Plan
title: "Compose a large file from uploaded and copied parts"
description: "Files, order of work and green condition for composing a large file from ordered copy and upload parts."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/large-compose-mixed/spec.md
---

# Plan: Compose a large file from uploaded and copied parts

The intent and requirements are in `docs/product-specs/features/large-compose-mixed/intent.md` and `docs/product-specs/features/large-compose-mixed/spec.md`.

Wave: 4 (after Wave 3). Depends on: foundation (Wave 0), files-server-side-copy (`copy_part` primitive), large-multipart (part-upload path and `b2_start_large_file`/`b2_finish_large_file`/`b2_cancel_large_file`).

## Files that change

- `src/files/compose.rs` (new): add a compose entry point and a bounded-memory part-upload path. A rewindable temporary-file body and shared renewable part endpoint must return the upload response SHA-1; the existing `large_upload.rs` bytes-based part sender does not satisfy this contract. Reuse appropriate start/finish and retry behavior without relying on that sender.
- `src/files/mod.rs`: declare the compose module; `src/files/large_upload.rs`: expose the shared start and finish helpers to sibling modules without duplicating finish reconciliation. Compose uses its own shared part-endpoint and drop guard to meet its distinct streaming and cleanup contract.
- `src/files/copy.rs`: reuse `copy_part` as specified in `files-server-side-copy` R8; do not alter it.
- `tests/large_compose_mixed.rs` (new): offline tests against `MockTransport`, including a compile-fail doc test for R8.
- `tests/fixtures/synthetic/compose/` and `tests/large_compose_wire.rs`: documentation-based start/copy-part/upload-part/finish/cancel responses and a transport test independent of the simulator; these examples are synthetic, not recordings.
- `.changes/unreleased/`: changie fragment.
- `../rust-sdk-demo/src/capabilities/large_compose_mixed.rs`: fill the capability with simulator conformance checks.

## Order of work

1. Local validation before any request: 2..=10,000 parts (R1); per-part rules (uploaded part positive known size at most 5,000,000,000 and at least 5,000,000 when non-final; copy part needs a source ID, ranges `bytes=a-b` with `a <= b` and both endpoints fitting signed 63-bit bounds, length at most 5,000,000,000; non-final whole-file copy rejected, final unknown copy allowed) (R2); overflow-safe total at most 10,000,000,000,000 bytes (R3).
2. `b2_start_large_file` once with `bucketId`, `fileName`, `contentType` (default `application/octet-stream`), `fileInfo` (`large_file_sha1`, `src_last_modified_millis`), optional retention and legal hold, and no `serverSideEncryption`; parts then processed in input order (R4, R10).
3. Copy part via `copy_part` with response checks (`fileId == largeFileId`, matching `partNumber`, `0 < contentLength <= 5,000,000,000`, non-empty SHA-1, range length consistent); overlapping ranges accepted (R5).
4. Upload part: read exactly the declared size, spool to a temp file while hashing, fetch the part URL once and reuse it, renew on retryable failure (up to 5 attempts) (R6).
5. `b2_finish_large_file` with SHA-1s ordered by part number; timeout then 400 reconciles via `b2_get_file_info` (R7).
6. No SSE-C parameter anywhere on the `compose` surface, with a compile-fail doc test (R8).
7. On explicit errors or cooperative caller cancellation, await `b2_cancel_large_file` with a fresh 30-second timeout and return both errors if cleanup fails. On drop or panic, a guard spawns best-effort cleanup on the captured runtime; it cannot report a cleanup error or guarantee execution once the runtime shuts down. Document this limitation on the public API and test both a live runtime and shutdown without promising cleanup after shutdown (R9).
8. Sequential processing assertion, one in-flight part at a time (R10).
9. Add the changie fragment; fill the demo stub; run the green condition below.

## Risks

- Spec area 1: orphaned unfinished large files accrue storage cost; the cancel path must run on cancellation and on panic (R9).
- Spec area 2: the copy primitive and upload-part path must keep stable interfaces across simulator and SDK implementations (R5, R6).

## Done — green condition (ALL hold before the next feature)

- `make verify` green; paste output.
- These tests pass and each FAILS when its corresponding behavior is reverted: `compose_part_count_bounds`, `compose_part_size_bounds`, `compose_final_unknown_copy_allowed`, `compose_total_bound_checked_overflow`, `compose_layout_boundaries_are_checked_without_requests`, `compose_rejects_invalid_layout_before_any_write`, `compose_calls_in_expected_order_and_finishes_with_ordered_hashes`, `compose_overlapping_copy_ranges_repeat_source_bytes`, `copy_part_inconsistent_response_fails`, `compose_renews_failed_part_url_and_reuses_it`, `compose_cancels_started_file_if_source_is_short`, `upload_part_inconsistent_response_cancels`, `finish_timeout_reconciles`, the `ComposeOptions` compile-fail doctest, `compose_cancels_after_caller_cancel`, `compose_reports_cleanup_failure_without_masking_original`, `compose_cancels_on_drop`, `compose_drop_during_explicit_cleanup_retries_best_effort`, `compose_cancels_on_panic`, `compose_drop_during_runtime_shutdown`, `compose_bounds_stalled_cleanup`, `compose_parts_processed_sequentially`, `compose_sends_caller_file_info_on_start`, `compose_copies_and_uploads_in_order`, and `documented_compose_wire_fixtures_decode_and_send_ordered_hashes`. Run `cargo test --doc --all-features` for the compile-fail check.
- `compose_cancels_on_panic` injects a panic after start and verifies cancellation while the runtime is alive. `compose_drop_during_runtime_shutdown` drops outside a runtime context and checks no panic and bounded, nonblocking shutdown; per [Tokio Handle::spawn](https://docs.rs/tokio/latest/tokio/runtime/struct.Handle.html#method.spawn), it does not assert that cancellation ran after shutdown.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/large_compose_mixed.rs` filled; `cargo run` (simulator) reports `large-compose-mixed` PASS (not PENDING).


## If the green condition fails

If not green after 3 attempts: file issue "large-compose-mixed: <blocker>", mark the stub Skipped with the link, and continue other work. Skipped is unfinished and cannot satisfy the feature Done condition or the master plan Goal.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/large_compose_mixed.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("large-compose-mixed")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `large-compose-mixed` with
**every** subcheck `PASS` (not a single stub flip). The existing offline unit tests remain required alongside this simulator-backed demo.
