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
- `src/files/upload.rs` (`UploadStream` one-shot adapter and existing `FilesClient::upload` entry point)
- `src/files/large_upload.rs` (existing slab reader, EOF-boundary decision and concurrent scheduling)
- `tests/large_unbound_incremental.rs`
- `tests/fixtures/v4/` (reuse large-file and single-upload fixtures)
- `../rust-sdk-demo/src/capabilities/large_unbound_incremental.rs`

## Order of work
1. `FilesClient::upload` accepts `UploadStream::new` for a single-pass byte `Stream`; read in part-size slabs with the 5 MB floor (R1). A custom replayable `UploadBody` with `len() == None` reaches the D7 prehash branch through the same entry point.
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
- `one_shot_stream_open_is_single_use` checks that the public adapter cannot be reopened, while
  `one_shot_stream_read_failure_is_not_retried` checks a source failure before any upload request.
  These do not establish server behavior.
- `unknown_stream_threshold_and_checksum_semantics` and
  `unknown_length_stream_dispatches_single_and_multipart_at_threshold` pin empty, short, exact-size and
  one-byte-over dispatch. Omission is expected only for single-pass sources; the expected sizes and
  request choices come from the B2 part-size contract, not an SDK-generated oracle.
- `uneven_stream_chunks_produce_exact_part_headers_and_ordered_finish` checks part numbers, lengths,
  ordered finish hashes, and fixed independent SHA-1 literals for the two input slabs. It supersedes the
  old `stream_part_headers_exact_length_and_sha1` and `stream_finish_orders_part_sha1s` names; it does
  not cover live B2 or asynchronous completion order.
- D7 is exercised by `unknown_length_replayable_multipart_hashes_before_start` (custom replayable
  `UploadBody`, correct prehash and `Verified`), `unknown_stream_preserves_caller_supplied_sha1` and
  `supplied_digest_on_one_shot_stream_is_recorded_and_verified` (caller checksum), and
  `unknown_stream_rejects_unverified_reserved_sha1_metadata`. Fixed SHA-1 literals are independent of
  the SDK implementation. These tests do not prove a caller's supplied digest before streaming begins.
- `unknown_stream_read_failure_after_first_part_cancels`,
  `unknown_unfused_stream_is_not_polled_after_eof`, and the concurrency suite's
  `unknown_length_stream_uploads_parts_concurrently` and
  `blocked_parts_apply_backpressure_to_known_and_unknown_sources` cover read errors, EOF, concurrent
  ordering and backpressure. `unknown_stream_part_limit_rejects_part_10001` checks the 10,000-part
  boundary; `unknown_stream_limit_cancels_without_uploading_extra_part` verifies cancellation and no
  extra upload with a mock-sized limit, not a 50 GB end-to-end transfer. The short non-fused source
  test `short_unfused_stream_is_not_polled_after_eof` catches an EOF-dispatch regression.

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
