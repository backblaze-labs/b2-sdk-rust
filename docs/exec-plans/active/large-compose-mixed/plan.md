---
type: Plan
title: "Compose a large file from uploaded and copied parts"
description: "Files, order of work and green condition for composing a large file from ordered copy and upload parts (deferred)."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/large-compose-mixed/spec.md
---

# Plan: Compose a large file from uploaded and copied parts (from intent.md and spec.md)

**Deferred — not built in this run.** The autonomous run skips this plan: the build agent must not implement it and must leave its demo stub PENDING (excluded from the "every non-deferred capability PASS" goal).

Wave: Deferred (after Wave 2). Depends on: foundation (Wave 0), files-server-side-copy (`copy_part` primitive), large-multipart (part-upload path and `b2_start_large_file`/`b2_finish_large_file`/`b2_cancel_large_file`).

## Files that change

- `src/files/upload.rs`: reuse the large-file part-upload path from `large-multipart`; add a compose entry point (or a new `compose` submodule beside it) without changing the shared primitives' interfaces.
- `src/files/copy.rs`: reuse `copy_part` as specified in `files-server-side-copy` R8; do not alter it.
- `tests/large_compose_mixed.rs` (new): offline tests against `MockTransport`, including a compile-fail doc test for R8.
- `tests/fixtures/v4/`: start/copy-part/upload-part/finish/cancel bodies and responses.
- `.changes/unreleased/`: changie fragment.
- `../rust-sdk-demo/src/capabilities/large_compose_mixed.rs`: stub for capability `large.compose_mixed`; remains PENDING while deferred.

## Order of work

1. Local validation before any request: 2..=10,000 parts (R1); per-part rules (uploaded part positive known size at most 5,000,000,000 and at least 5,000,000 when non-final; copy part needs a source ID, ranges `bytes=a-b` with `a <= b`, length at most 5,000,000,000; non-final whole-file copy rejected, final unknown copy allowed) (R2); overflow-safe total at most 10,000,000,000,000 bytes (R3).
2. `b2_start_large_file` once with `bucketId`, `fileName`, `contentType` (default `application/octet-stream`), `fileInfo` (`large_file_sha1`, `src_last_modified_millis`), optional retention and legal hold, and no `serverSideEncryption`; parts then processed in input order (R4, R10).
3. Copy part via `copy_part` with response checks (`fileId == largeFileId`, matching `partNumber`, `0 < contentLength <= 5,000,000,000`, non-empty SHA-1, range length consistent); overlapping ranges accepted (R5).
4. Upload part: read exactly the declared size, spool to a temp file while hashing, fetch the part URL once and reuse it, renew on retryable failure (up to 5 attempts) (R6).
5. `b2_finish_large_file` with SHA-1s ordered by part number; timeout then 400 reconciles via `b2_get_file_info` (R7).
6. No SSE-C parameter anywhere on the `compose` surface, with a compile-fail doc test (R8).
7. Cancellation: on error, caller cancel, drop or panic call `b2_cancel_large_file` on a fresh 30-second context; return both errors when cleanup also fails (R9).
8. Sequential processing assertion, one in-flight part at a time (R10).
9. Add the changie fragment; fill the demo stub; run the green condition below (only when a later run un-defers this plan).

## Risks

- Spec area 1: orphaned unfinished large files accrue storage cost; the cancel path must run on cancellation and on panic (R9).
- Spec area 2: the copy primitive and upload-part path must keep stable interfaces because this build is deferred (R5, R6).

## Done — green condition (ALL hold before the next feature)

Applies only when a later run un-defers this plan; the autonomous run skips it.

- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `compose_part_count_bounds`, `compose_part_size_bounds`, `compose_nonfinal_whole_copy_rejected`, `compose_final_unknown_copy_allowed`, `compose_total_bound_checked_overflow`, `compose_calls_in_expected_order`, `copy_part_request_body_and_overlap`, `copy_part_inconsistent_response_fails`, `upload_part_renews_url_on_failure`, `upload_part_short_source_fails`, `finish_sha1_array_ordered`, `finish_timeout_reconciles`, `compose_has_no_sse_c_option`, `compose_cancels_on_error`, `compose_cancels_after_caller_cancel`, `compose_reports_cleanup_failure`, `compose_cancels_on_drop`, `compose_parts_processed_sequentially`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/large_compose_mixed.rs` filled; `cargo run` (simulator) reports `large-compose-mixed` PASS (not PENDING).

If not green after 3 attempts: file issue "large-compose-mixed: <blocker>", mark the stub Skipped with the link, continue.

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
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
