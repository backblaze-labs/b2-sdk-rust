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
- `src/files/download.rs`: optional `progress(...)` on the download builders; `total` from `Content-Length` or `Content-Range`; zero-length range issues no request. Separate the internal body poll from public delivery: `Stream::poll_next` counts bytes it returns, while `AsyncRead::poll_read` counts only bytes copied into the caller buffer, including later buffered reads. Never meter both the internal poll and the public delivery. Add an `AsyncRead` small-buffer case to `async_read_small_buffers_count_bytes_once`.
- `src/lib.rs`: re-export the callback type if public.
- `tests/client_progress.rs` (new): the spec's tests on the simulator / `MockTransport`.
- `../rust-sdk-demo/src/capabilities/client_progress.rs`: fill the stub.
- `.changes/unreleased/<fragment>.yaml`.

## Order of work
1. Reporter with no-op when unset: builders accept `progress(Fn(u64, i64) + Send + Sync + 'static)`; unset creates no task or counter through the shared optional-owner constructor (R1); `no_callback_creates_no_progress_owner` pins that constructor. Create the reporter once at the outer upload entry point, pass it through inner calls, and remove the callback from options before the short unknown-stream fallback so no second owner or terminal event is created. Add public rustdoc and a compiling example for optional setup, unknown total `-1`, coalescing, terminal-on-error without implying success, and panic handling. Test `progress_is_optional_and_unset_by_default`, plus short unknown and empty unknown sources in `known_and_unknown_upload_totals_and_terminal_bytes` and `known_empty_upload_emits_one_terminal_callback`, `empty_unknown_stream_emits_only_one_terminal`; the independent expected totals are `(3, -1)` for the three-byte unknown fixture and `(0, -1)` for the empty unknown fixture (blazer sets totals only from a successful size probe); the known-empty fixture expects `(0, 0)`.
2. Owner task: producers do atomic add + notify only; the owner coalesces and runs the synchronous callback on a dedicated OS thread, outside Tokio's blocking pool and any lock, serialized and monotonic (R2, R10). `file_upload_progress_does_not_hold_tokio_blocking_pool` runs a file upload with one Tokio blocking thread. Tests `concurrent_parts_deliver_serial_monotonic_progress`, `progress_callback_can_reenter_client`, `slow_callback_does_not_block_upload_io`.
3. Terminal call: `finish()` sets stop, notifies and awaits the owner; normal success and error paths await `finish()` before returning; a drop guard initiates asynchronous terminal delivery on forced cancellation; exactly once, nothing after (R6), except that a panicking callback disables all later callbacks including the terminal one (R9). A slow callback cannot block network I/O, but the final transfer result waits for the terminal callback; the test observes transport completion before releasing the callback and then awaits the final result. Before a download or parallel stream yields a terminal error, poll the owner to completion; `checksum_error_waits_for_terminal_progress_before_returning` pins checksum-error ordering. Tests `upload_validation_error_waits_for_terminal_progress`, `cancelling_upload_eventually_emits_terminal_progress`, `known_empty_upload_emits_one_terminal_callback`, `empty_unknown_stream_emits_only_one_terminal`, `no_callback_after_terminal`.
4. Upload totals: known source bytes remaining at the start of this transfer, `-1` for unbounded streams, `0` for empty (R3); for resume this includes reused parts present in that source, so credited bytes and total cover the same data. Final `done` equals payload bytes (R5).
5. Per-part high-water mark with `fetch_max`, capped at part length, excluding trailing SHA1 (R8). Tests `multipart_retry_does_not_double_count_consumed_bytes`, `single_upload_retry_does_not_double_count_consumed_bytes`, `trailing_sha1_bytes_do_not_count_as_progress`.
6. Resume credit for completed parts through the normal callbacks (R7), `resume_credits_completed_parts_in_progress`; assert that total is the complete length of the supplied remaining source, including reused parts.
7. Download totals: preserve the existing mandatory `Content-Length` and range validation; successful whole and range responses have a known total. A 416 has total `0`; an open-ended 206 uses `Content-Length`; zero range total `0` requires no request (R4). Missing required headers remain errors. Create download and parallel reporters before request/validation with initial total `-1`, set the total after valid headers and before reporting bytes, and await terminal `(0, -1)` for pre-response errors such as 404. Cover 416, open-ended ranges, missing-header errors and pre-response 404 in `range_progress_covers_zero_beyond_eof_and_open_ended`, `download_missing_length_reports_terminal_error`, and `terminal_progress_is_emitted_for_pre_response_errors`.
8. Panic isolation: `catch_unwind` and disable further callbacks; the SDK emits no log output or logging dependency, per `docs/exec-plans/active/rust-sdk-build/decisions.md` §D4 (R9). The process-wide Rust panic hook is external to the SDK and may independently print the panic payload; `panic = "abort"` cannot be caught.
9. Fill the demo stub and add the changie fragment.

## Risks
- Area 1 (terminal call depends on `finish()` or the drop guard): test success, error, cancel and zero-byte paths (R6).
- Area 2 (per-part high-water accounting under retry): R8 tests; run a mutation check on the meter if tooling exists.
- Area 3 (coalescing means callers cannot rely on intermediate values or call counts): assert only on monotonicity and the terminal value, never on call count.
- Resume credit uses the implemented `large-resume` part-matching API and is required for R7.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These behavior tests pass and pin the new callback API; `progress_is_optional_and_unset_by_default` is an existing-behavior regression guard: `progress_is_optional_and_unset_by_default`, `concurrent_parts_deliver_serial_monotonic_progress`, `progress_callback_can_reenter_client`, `known_and_unknown_upload_totals_and_terminal_bytes`, `terminal_progress_is_emitted_for_pre_response_errors`, `whole_object_download_reports_content_length_total`, `download_missing_length_reports_terminal_error`, `range_progress_covers_zero_beyond_eof_and_open_ended`, `async_read_small_buffers_count_bytes_once`, `upload_validation_error_waits_for_terminal_progress`, `cancelling_upload_eventually_emits_terminal_progress`, `known_empty_upload_emits_one_terminal_callback`, `empty_unknown_stream_emits_only_one_terminal`, `no_callback_after_terminal`, `resume_credits_completed_parts_in_progress`, `multipart_retry_does_not_double_count_consumed_bytes`, `single_upload_retry_does_not_double_count_consumed_bytes`, `trailing_sha1_bytes_do_not_count_as_progress`, `panicking_progress_callback_does_not_fail_upload`, `slow_callback_does_not_block_upload_io`, `parallel_retry_progress_does_not_double_count`.
- Expected values are fixed from the test inputs and the cited contract, not read back from the implementation: `known_and_unknown_upload_totals_and_terminal_bytes` checks the literal three-byte payload against `(3, 3)` and `(3, -1)`; `known_empty_upload_emits_one_terminal_callback` checks `(0, 0)`; `empty_unknown_stream_emits_only_one_terminal` checks `(0, -1)`. The unknown-size expectation follows blazer's [size probe](https://github.com/Backblaze/blazer/blob/cc4052204b1728ced3f93c9e512083383f984058/b2/writer.go#L710-L748).
- `whole_object_download_reports_content_length_total` checks the five-byte fixture against `(5, 5)`; `download_missing_length_reports_terminal_error` and `terminal_progress_is_emitted_for_pre_response_errors` require `(0, -1)` without relaxing validation. Range checks use the five-byte fixture and explicit clipped/empty expectations. The three-part resume test uses two fixed 5 MB slabs and one byte, with the first 5 MB already stored; the expected total is 10,000,001, and only the other two parts are sent. Retry tests deliberately consume a request or partial chunk before retrying and assert the original fixed payload size, never a count derived from the reporter. The small-buffer test uses 65,537 bytes and 1,024-byte reads; terminal, cancellation, panic, re-entry, slow-callback, trailer, and no-later-callback tests assert their separately named behavior.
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
