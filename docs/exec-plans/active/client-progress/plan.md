---
type: Plan
title: "Report upload and download progress"
description: "Files, order of work and green condition for the per-transfer progress callback on uploads and downloads."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/client-progress/spec.md
---

# Plan: Report upload and download progress

The intent is `docs/product-specs/features/client-progress/intent.md`; requirements R1–R10 are in `docs/product-specs/features/client-progress/spec.md`.
Wave: 3. Depends on: foundation (Wave 0), `files-upload` and `files-download-content` (hooks into their body wrapper and download stream; resume credit also touches `large-resume`).

## Files that change
- `src/progress.rs` (new; not in the ARCHITECTURE module map, add it there): `ProgressReporter` (atomic pending bytes, `Notify`, stop flag, owner task, `catch_unwind`), drop guard, per-part high-water meter.
- `src/files/upload.rs`: optional `progress(...)` on the upload builder; metered body wrapper counting polled bytes; resume credit when a completed part is reached; exclude the trailing 40-byte SHA1.
- `src/files/large_upload.rs`: meter `send_large_parts` and `send_large_part`, maintain per-part high-water marks, and credit parts verified by `verify_resume_parts`.
- `src/files/parallel.rs`: add `ParallelDownloadOptions::progress`; count bytes only when `ParallelDownload::poll_next` emits them, never in retried chunk readers; total is `metadata.content_length`. Add `parallel_retry_progress_does_not_double_count`.
- `src/files/download.rs`: optional `progress(...)` on the download builders; `total` from `Content-Length` or `Content-Range`; zero-length range issues no request. Separate the internal body poll from public delivery: `Stream::poll_next` counts bytes it returns, while `AsyncRead::poll_read` counts only bytes copied into the caller buffer, including later buffered reads. Never meter both the internal poll and the public delivery. Add an `AsyncRead` small-buffer case to `terminal_done_equals_bytes_on_success`.
- `src/lib.rs`: re-export the callback type if public.
- `Cargo.toml`: add the `log` facade for the fixed, payload-free callback-panic diagnostic.
- `tests/client_progress.rs` (new): the spec's tests on the simulator / `MockTransport`.
- `../rust-sdk-demo/src/capabilities/client_progress.rs`: fill the stub.
- `.changes/unreleased/<fragment>.yaml`.

## Order of work
1. Reporter with no-op when unset: builders accept `progress(Fn(u64, i64) + Send + Sync + 'static)`; unset creates no task or counter (R1). Create the reporter once at the outer upload entry point, pass it through inner calls, and remove the callback from options before the short unknown-stream fallback so no second owner or terminal event is created. Add public rustdoc and a compiling example for optional setup, unknown total `-1`, coalescing, terminal-on-error without implying success, and panic handling. Test `progress_is_optional_and_unset_by_default`, plus short unknown and empty unknown sources in `known_and_unknown_totals` and `zero_byte_transfer_emits_terminal`; both report `-1` even if EOF reveals an empty source.
2. Owner task: producers do atomic add + notify only; the owner coalesces and runs the synchronous callback on a dedicated blocking thread, outside any lock, serialized and monotonic (R2, R10). Tests `concurrent_part_uploads_report_serialized_monotonic_progress`, `callback_can_reenter_client_without_deadlock`, `slow_callback_does_not_stall_transfer`.
3. Terminal call: `finish()` sets stop, notifies and awaits the owner; normal success and error paths await `finish()` before returning; a drop guard initiates asynchronous terminal delivery on forced cancellation; exactly once, nothing after (R6), except that a panicking callback disables all later callbacks including the terminal one (R9). A slow callback cannot block network I/O, but the final transfer result waits for the terminal callback; the test observes transport completion before releasing the callback and then awaits the final result. Tests `terminal_callback_fires_on_error_and_cancel_and_result_is_err`, `zero_byte_transfer_emits_terminal`, `no_callback_after_terminal`.
4. Upload totals: known source bytes remaining at the start of this transfer, `-1` for unbounded streams, `0` for empty (R3); for resume this includes reused parts present in that source, so credited bytes and total cover the same data. Final `done` equals payload bytes (R5).
5. Per-part high-water mark with `fetch_max`, capped at part length, excluding trailing SHA1 (R8). Tests `retry_does_not_regress_or_double_count`, `trailing_sha1_bytes_are_not_counted`.
6. Resume credit for completed parts through the normal callbacks (R7), `resume_credits_completed_parts`; assert that total is the complete length of the supplied remaining source, including reused parts.
7. Download totals: preserve the existing mandatory `Content-Length` and range validation; successful whole and range responses have a known total. A 416 has total `0`; an open-ended 206 uses `Content-Length`; zero range total `0` requires no request (R4). Missing required headers remain errors. Create download and parallel reporters before request/validation with initial total `-1`, set the total after valid headers and before reporting bytes, and await terminal `(0, -1)` for pre-response errors such as 404. Cover 416, open-ended ranges, missing-header errors and pre-response 404 in `range_total_is_clipped_at_eof_and_zero_range_makes_no_request`, `download_total_from_content_length_and_pre_response_error`, and `terminal_callback_fires_on_error_and_cancel_and_result_is_err`.
8. Panic isolation: `catch_unwind`, disable further callbacks, emit a fixed message through `log` without the payload (R9). The process-wide Rust panic hook is external to the SDK and may independently print the panic payload; `panic = "abort"` cannot be caught.
9. Fill the demo stub and add the changie fragment.

## Risks
- Area 1 (terminal call depends on `finish()` or the drop guard): test success, error, cancel and zero-byte paths (R6).
- Area 2 (per-part high-water accounting under retry): R8 tests; run a mutation check on the meter if tooling exists.
- Area 3 (coalescing means callers cannot rely on intermediate values or call counts): assert only on monotonicity and the terminal value, never on call count.
- Resume credit uses the implemented `large-resume` part-matching API and is required for R7.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `progress_is_optional_and_unset_by_default`, `concurrent_part_uploads_report_serialized_monotonic_progress`, `callback_can_reenter_client_without_deadlock`, `known_and_unknown_totals`, `download_total_from_content_length_and_pre_response_error`, `range_total_is_clipped_at_eof_and_zero_range_makes_no_request`, `terminal_done_equals_bytes_on_success`, `terminal_callback_fires_on_error_and_cancel_and_result_is_err`, `zero_byte_transfer_emits_terminal`, `no_callback_after_terminal`, `resume_credits_completed_parts`, `retry_does_not_regress_or_double_count`, `trailing_sha1_bytes_are_not_counted`, `panicking_callback_does_not_fail_transfer`, `slow_callback_does_not_stall_transfer`, `parallel_retry_progress_does_not_double_count`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/client_progress.rs` filled; `cargo run` (simulator) reports `client-progress` PASS (not PENDING).
If not green after 3 attempts: file issue "client-progress: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/client_progress.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("client-progress")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `client-progress` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
