---
type: Plan
title: "Parallel ranged download of a large file"
description: "Files, order of work and green condition for bounded parallel ranged download pinned to one file ID."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/large-parallel-download/spec.md
---

# Plan: Parallel ranged download of a large file

Source: [intent](../../../product-specs/features/large-parallel-download/intent.md) and [spec](../../../product-specs/features/large-parallel-download/spec.md).

Wave: 2. Depends on: foundation (Wave 0), files-download-by-id (by-ID chunk requests, SSE-C), files-metadata (file model and response parsing), files-download-content (shared `validate_range_reply`).

## Files that change

- `src/files/download.rs`: add the parallel path: pinning, chunk planner, semaphore-bounded workers, bounded reorder buffer, ordered SHA-1, cancellation on drop.
- `src/files/mod.rs`: expose the parallel download entry point and its options (concurrency, chunk size, optional SSE-C key).
- `tests/large_parallel_download.rs` (new): offline tests against `MockTransport` with scripted latencies.
- `tests/fixtures/v4/`: ranged 206 chunk responses, `HEAD` response for an ID target, 416 empty-object reply, large file with `large_file_sha1`.
- `.changes/unreleased/`: changie fragment.
- `../rust-sdk-demo/src/capabilities/large_parallel_download.rs`: fill the stub for capability `large.parallel_download`.
- `docs/product-specs/` capability registry row for `b2_get_file_info` is to be updated by the orchestrator (spec area 3); do not edit it in this run.

## Order of work

1. Pure chunk planner first, with a property-test red: contiguous, non-overlapping, covers `[0, length)`, last chunk shortened, inclusive `bytes=a-b` (R3).
2. Pinning: name target via the first ranged by-name GET (`bytes=0-<chunk-1>`) reading `X-Bz-File-Id` and total length; ID target via one `HEAD`; fail when no file ID; pre-pin failures may retry by name, but every request after the ID is known—including a retry of chunk 0—uses that ID (R1).
3. Options: default concurrency 4 (range 1..=32, else `InvalidConfig`), default chunk 10,000,000, chunk size 0 rejected (R4, R9).
4. Drive at most `concurrency` request futures from the output stream with `FuturesUnordered` and a bounded reorder buffer; a buffer returns only after the consumer drained it; delivery remains ordered (R4, R5).
5. Per-chunk validation through the shared `validate_range_reply`; a nonconforming chunk fails the whole download as `ErrorKind::StreamIo` with the `InvalidRangeResponse` source, never retried (R6).
6. Per-chunk independent retry within the 20-try download budget, reset the chunk buffer, a fatal error cancels siblings (R7).
7. In-order SHA-1 from `contentSha1` or `large_file_sha1` (case-insensitive); `ChecksumMismatch` at the end, else `verification: Unavailable` (R8).
8. Empty object: 416 on first chunk, 200 with length 0, or `HEAD` length 0 yields an empty stream with no by-ID chunk request (R9).
9. Drop or deadline drops all in-flight request futures synchronously; no independently spawned tasks remain (R10).
10. Send the SSE-C key on the pin, the `HEAD` and every chunk (R11).
11. Torn-read tests: change the visible version mid-download and after chunk 0 truncates; output stays pinned and the chunk-0 retry uses the ID. Separately test pre-pin 503 retries by name (R1, R2).
12. Add the changie fragment; fill the demo stub; run the green condition below.

## Risks

- Spec area 1: a by-name chunk after the pin silently allows torn reads; R1/R2 are an integrity gate, run the surviving-mutant gate.
- Spec area 2: the reorder buffer must stay bounded or a slow first chunk exhausts memory (R4, R5).
- Spec area 3: the capability registry lists `b2_get_file_info` for this feature but this design never calls it (R1); orchestrator updates the row.

## Done — green condition (ALL hold before the next feature)

- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `parallel_pins_file_id_and_never_requests_by_name`, `pin_without_file_id_fails`, `parallel_download_survives_name_change`, `chunk_zero_retry_uses_pinned_id`, `pre_pin_retry_uses_name`, `chunk_ranges_cover_length_exactly`, `concurrency_bound_respected`, `concurrency_out_of_range_rejected`, `out_of_order_completion_yields_ordered_bytes`, `reorder_buffer_never_exceeds_concurrency`, `bad_chunk_range_fails_whole_download`, `chunk_retry_is_independent`, `fatal_chunk_error_cancels_siblings`, `parallel_sha1_verified_in_order`, `parallel_sha1_unavailable`, `empty_object_no_chunk_requests`, `chunk_size_zero_rejected`, `default_chunk_size_is_ten_million`, `drop_cancels_all_chunks`, `parallel_sends_sse_c_on_all_requests`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/large_parallel_download.rs` filled; `cargo run` (simulator) reports `large-parallel-download` PASS (not PENDING).

If not green after 3 attempts: file issue "large-parallel-download: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/large_parallel_download.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("large-parallel-download")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `large-parallel-download` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
