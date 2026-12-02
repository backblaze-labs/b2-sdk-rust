---
type: Plan
title: "Plan: Large-file multipart upload"
description: "Steps, files and green condition for the b2_start_large_file / upload_part / finish protocol with ordered part checksums."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/large-multipart/spec.md
---

# Plan: Large-file multipart upload (from intent.md and spec.md)
Wave: 2. Depends on: foundation (Wave 0), files-upload.

## Files that change
- `src/files/upload.rs` (existing `FilesClient::upload` entry point and part-size option)
- `src/files/large_upload.rs` (existing sequential multipart path, part layout, finish and cancel handling)
- `src/types/` (start/part/finish wire types)
- `tests/large_multipart.rs`
- `tests/fixtures/v4/` (`b2_start_large_file`, `b2_get_upload_part_url`, `b2_upload_part`, `b2_finish_large_file`, `b2_cancel_large_file`, `b2_get_file_info`)
- `../rust-sdk-demo/src/capabilities/large_multipart.rs`

## Order of work
1. Fixtures and wire types; `large_start_sends_name_info_and_type` (R1).
2. Part-size config and validation: session default, 5 MB floor, `InvalidConfig` before any request (R2).
3. Part layout: count 2..=10,000, 1..=N numbering, 10 TB cap, non-final parts 5 MB..5 GB, table test incl. exact multiples (R3, R4).
4. Part upload via `b2_get_upload_part_url` + `b2_upload_part` with part number, exact length, per-part SHA-1; SHA-1 mismatch is an error, not retried (R5).
5. Part retry: new part URL (max 5), up to 20 tries, no `b2_authorize_account` (R6).
6. Finish with `partSha1Array` in part order, length equal to part count (R7).
7. Apply D7: send a supplied or bounded-prehash SHA-1, omit it for single-pass sources without one, and report verification unavailable; expose `none` contentSha1 as absent (R8).
8. Finish timeout then 400: reconcile through `b2_get_file_info` (R9).
9. On unrecoverable error or cancellation: best-effort `b2_cancel_large_file`, original error preserved (R10). Drop cancellation uses the retained Tokio runtime handle; it requires that runtime to remain running. Test dropping after part 1 and assert the exact started file ID is canceled once.
10. Exercise the existing `FilesClient::upload` multipart delegate; fill the demo stub, changie fragment, `make verify`.

## Risks
- Spec area 1: wrong part-number or `partSha1Array` order yields a corrupt file B2 may accept; R7 out-of-order test plus a surviving-mutant gate.
- Spec area 2: abandoned unfinished large files keep billable storage; R10.
- Spec area 3: `none` checksum making verification pass vacuously; R8.

## Done — green condition (ALL hold before the next feature)

- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `large_start_sends_name_info_and_type`, `large_rejects_part_size_below_5mb`, `large_default_part_size_from_session`, `large_part_count_limits`, `large_rejects_over_10tb`, `large_part_sizes_non_final_minimum`, `large_part_headers`, `large_part_sha1_mismatch_is_error`, `large_part_503_gets_new_part_url_no_reauthorize`, `large_finish_orders_part_sha1s`, `large_file_sha1_in_info`, `large_none_content_sha1_is_absent`, `large_finish_timeout_reconciles_via_get_file_info`, `large_failure_cancels_upload`, `large_cancel_failure_does_not_mask_error`, and `dropping_multipart_future_outside_runtime_cancels_started_upload` after the first part.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/large_multipart.rs` filled; `cargo run` (simulator) reports `large-multipart` PASS (not PENDING).

If not green after 3 attempts: file issue "large-multipart: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/large_multipart.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("large-multipart")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `large-multipart` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
