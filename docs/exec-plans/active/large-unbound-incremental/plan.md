---
type: Plan
title: "Plan: Unknown-length stream upload"
description: "Steps, files and green condition for slab-based upload of streams of unknown length with single-upload fallback."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/large-unbound-incremental/spec.md
---

# Plan: Unknown-length stream upload (from intent.md and spec.md)
Wave: 2. Depends on: foundation (Wave 0), files-upload, large-multipart (and large-concurrent-parts for backpressure).

## Files that change
- `src/files/upload.rs` (`upload_stream`, slab reader, EOF-boundary decision, buffer gauge)
- `tests/large_unbound_incremental.rs`
- `tests/fixtures/v4/` (reuse large-file and single-upload fixtures)
- `../rust-sdk-demo/src/capabilities/large_unbound_incremental.rs`

## Order of work
1. `upload_stream` accepting `AsyncRead + Send + Unpin` or a byte `Stream`; read in part-size slabs with the 5 MB floor (R1).
2. Fill the first slab and peek one more byte to decide: EOF before full slab is a single `b2_upload_file`, never `b2_start_large_file` (R2).
3. Exactly one full slab then EOF is a single upload, not a one-part large file (R3).
4. A second byte after a full slab starts a large file; slab 1 is part 1, then 2..N (R4).
5. Per-slab SHA-1 and exact `Content-Length`; short final slab allowed (R5).
6. Ordered `partSha1Array` at finish; apply D7 to supplied, replayable-prehashed, and single-pass sources, reporting verification unavailable when omitted (R6).
7. Backpressure from the concurrency bound: at most `concurrency` slabs plus the one being filled buffered (R7).
8. Part retry from the buffered slab with a new part URL; read error cancels best-effort, returns the read error, not retried (R8).
9. Fail with `InvalidConfig` beyond 10,000 parts, cancel, never upload part 10,001 (R9).
10. Drop stops reading, aborts in-flight parts, cancels the large file (R10).
11. Wire `files-upload` unknown-length delegation to this; fill the demo stub, changie fragment, `make verify`.

## Risks
- Spec area 1: the "exactly one part then EOF" off-by-one creates an invalid one-part large file; R3, R4 and a surviving-mutant gate.
- Spec area 2: no whole-file checksum weakens end-to-end verification; documented, callers needing it use a seekable source (R6).
- Spec area 3: memory use at high concurrency with large parts; R7.

## Done — green condition (ALL hold before the next feature)

- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `stream_slabs_match_part_size`, `stream_short_eof_uses_single_upload`, `stream_exact_one_part_is_single_upload`, `stream_over_one_part_starts_large_file`, `stream_part_headers_exact_length_and_sha1`, `stream_final_short_part_allowed`, `stream_finish_orders_part_sha1s`, `stream_has_no_large_file_sha1`, `stream_caller_supplied_sha1_written_to_info`, `stream_memory_bounded_by_concurrency`, `stream_part_retry_from_buffer`, `stream_source_error_cancels_and_is_not_retried`, `stream_exceeding_10000_parts_fails`, `stream_drop_stops_reading_and_cancels`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/large_unbound_incremental.rs` filled; `cargo run` (simulator) reports `large-unbound-incremental` PASS (not PENDING).

If not green after 3 attempts: file issue "large-unbound-incremental: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/large_unbound_incremental.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("large-unbound-incremental")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `large-unbound-incremental` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
