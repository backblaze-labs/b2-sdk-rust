---
type: Spec
title: "Report upload and download progress"
description: "Numbered requirements and design for the per-transfer progress callback on uploads and downloads."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/client-progress/intent.md
---

# Spec: Report upload and download progress

> The 0.2.0 API supersedes the original callback spelling and sentinel below: use
> `with_progress(Fn(u64, Option<u64>))`, with `None` for unknown and `Some(0)` for known empty.
> See [public API conventions](../../../public-api-conventions.md).

From: `docs/product-specs/features/client-progress/intent.md` (Felipe Fumero). Status: ready for review.
Covers capability: `client.progress`.
Parity target: blazer [progress reporter](https://github.com/Backblaze/blazer/blob/cc4052204b1728ced3f93c9e512083383f984058/b2/progress.go), [writer](https://github.com/Backblaze/blazer/blob/cc4052204b1728ced3f93c9e512083383f984058/b2/writer.go), [reader](https://github.com/Backblaze/blazer/blob/cc4052204b1728ced3f93c9e512083383f984058/b2/reader.go), and [range reader](https://github.com/Backblaze/blazer/blob/cc4052204b1728ced3f93c9e512083383f984058/b2/b2.go). Items marked "recommendation" have no blazer counterpart.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: upload/download updates were monotonic and terminal. Callback panic
handling and forced cancellation remain offline coverage.
[Demo evidence](../../live-verification.md#client-behavior-and-inbound-webhooks).

## What it does
Lets a caller attach a progress callback to a single upload or download. The callback receives
`(done: u64, total: i64)`; `total` is `-1` when unknown. Uploads report payload bytes as they are read for upload
(including parts credited from a resumed upload); downloads report bytes delivered. Callbacks for one transfer run
on one owner task, are serialized, cumulative and monotonic, and end with a terminal call unless a callback panics.

## What it does not do
Does not prove success: the terminal callback also fires after a failure or cancellation, and for an upload
"done equals total" means bytes were read, not that B2 accepted them. Does not aggregate across transfers. Does not
provide throttling, rate limiting, or cancellation through the callback. Does not report retried bytes twice (a
retry restarts a part's reads but `done` never decreases or double-counts). Does not guarantee every intermediate
value: updates may be coalesced.

## Limits & caveats
`total = -1` when an upload source's length cannot be probed (an unbounded stream) or a download fails
before its length is known; `total = 0` for a known-empty source or a zero-length range. Except after a callback panic, the terminal call is made and may repeat
the previous `done`, so a caller cannot tell it apart by value. Always check the transfer's returned `Result`. The
callback runs on its own task, never under a transfer lock, so a slow callback delays later updates but not the
transfer, and re-entering the client from it is safe. A panic in the callback is caught without SDK logging,
and disables further callbacks for that transfer (recommendation, blazer silent, unverified live); the transfer itself continues.
The SDK emits no log output or logging dependency, as required by `docs/exec-plans/active/rust-sdk-build/decisions.md` §D4; the process panic hook may independently emit a panic payload.
This applies when panics unwind; `panic = "abort"` cannot be caught.
For a finite download range, `total` is the bytes actually available (clipped at end of file), not the requested
length.

## Requirements

- **R1.** Upload and download builders MUST accept an optional `progress(Fn(u64, i64) + Send + Sync + 'static)`
  callback; when unset no reporter, task or counter is created (blazer `newProgressReporter` returns nil and
  `add` is a nil-check). — Verify: `progress_is_optional_and_unset_by_default`, `no_callback_creates_no_progress_owner`.
- **R2.** Callbacks for one transfer MUST be delivered from a single owner task (so never concurrent), MUST NOT be
  invoked while holding a transfer lock, and `done` MUST be non-decreasing even when parts upload concurrently.
  — Verify: `concurrent_parts_deliver_serial_monotonic_progress` (4 parallel parts; an atomic
  in-callback guard detects overlap) and `progress_callback_can_reenter_client` (blazer
  `TestProgressSlowCallbackCanReenterTransfer`, `TestProgressCallbackCanReenterClientStatus`).
- **R3.** An upload whose source length is known (file, buffer, seekable reader, including a resume of one) MUST
  report the source length remaining at transfer start as `total` (including reused parts credited by R7); a stream of unknown length MUST report `-1` even when it yields no bytes; a known empty source MUST report `0`. (Blazer sets the total only from a successful size probe in `ReadFrom`, otherwise `-1`.) — Verify:
  `known_and_unknown_upload_totals_and_terminal_bytes`.
- **R4.** A successful whole-object download MUST report `Content-Length` as `total`; required content length
  and range validation remain unchanged, so missing required headers are errors. A finite range MUST report the bytes
  actually available, `min(object_size - offset, length)` floored at 0, from the `206`/`Content-Range` response;
  errors before a total is known report `-1`; a zero-length range MUST report total `0` and issue no download request (blazer
  `Reader.Progress` doc, `initFunc`, `TestProgressRangeBeyondEOFUsesActualTotal`,
  `TestProgressRangeUnknownWhenHEADUnavailable`). — Verify: `terminal_progress_is_emitted_for_pre_response_errors`,
  `range_progress_covers_zero_beyond_eof_and_open_ended`, `whole_object_download_reports_content_length_total`,
  and `download_missing_length_reports_terminal_error`.
- **R5.** The final reported `done` for a fully successful transfer MUST equal the payload bytes transferred. —
  Verify: `async_read_small_buffers_count_bytes_once`.
- **R6.** Except after a callback panic (R9), a terminal callback MUST be emitted exactly once on success, failure and
  cancellation (even for a zero-byte transfer and even if it repeats the last value), no callback MUST follow it,
  and the terminal callback alone does not imply success. Forced future cancellation initiates terminal delivery
  asynchronously because Rust drop cannot await; explicit completion waits for the terminal callback. It MUST be delivered before the transfer's `close`/`finish`/stream-end returns
  (blazer `finish` waits for the owner). — Verify: `upload_validation_error_waits_for_terminal_progress`, `terminal_progress_is_emitted_for_pre_response_errors`,
  `cancelling_upload_eventually_emits_terminal_progress`, `checksum_error_waits_for_terminal_progress_before_returning`,
  `known_empty_upload_emits_one_terminal_callback`, `empty_unknown_stream_emits_only_one_terminal`, `no_callback_after_terminal`.
- **R7.** A resumed multipart upload MUST credit the bytes of each already-completed part to `done` when the upload
  reaches that part, before uploading the remaining parts' bytes for it, through the normal callbacks (not a
  dedicated one). — Verify: `resume_credits_completed_parts_in_progress` (3 parts, part 1 completed, `concurrency = 1`: the
  first callback has `done >= part1_len`; only parts 2-3 are uploaded; final `done` equals the total).
- **R8.** A retried part or request MUST NOT make `done` decrease or double-count: each part keeps a high-water mark
  of bytes counted that survives retry, rewind and re-upload; the contribution is capped at the part's payload
  length and excludes any trailing 40-byte SHA1 appended to a streamed part (blazer `meteredReader.reported`,
  `progressSize`; `TestProgressMeterResetDoesNotDoubleCount`). — Verify:
  `multipart_retry_does_not_double_count_consumed_bytes`, `single_upload_retry_does_not_double_count_consumed_bytes`, `trailing_sha1_bytes_do_not_count_as_progress`.
- **R9.** A panicking callback MUST NOT abort the transfer or poison the client; it is caught without SDK logging,
  and further callbacks for that transfer are skipped (recommendation, blazer silent, unverified live: an uncaught panic
  there ends the process). — Verify: `panicking_progress_callback_does_not_fail_upload`.
- **R10.** A slow callback MUST NOT block the I/O path: producers only add to an atomic counter and wake the owner,
  which invokes synchronous callbacks on a blocking thread. — Verify: `slow_callback_does_not_block_upload_io`, `file_upload_progress_does_not_hold_tokio_blocking_pool`
  (the transport completes while the callback is blocked; releasing the callback lets the terminal call run
  and the transfer future return, as required by R6).

## Design

A `ProgressReporter` (created only when a callback is set) holds the `Arc<dyn Fn(u64, i64) + Send + Sync>`, the
an initially unknown `total` set after valid response headers, an `AtomicU64` of pending bytes, a `tokio::sync::Notify` and a stop flag, and spawns one owner that dispatches synchronous callbacks on a blocking thread.
Producers (the upload body wrapper and the download stream adapter) call `reporter.add(n)`, which is an atomic add
plus a notify and never calls user code. The owner loops: on wake it takes the pending bytes, adds them to a local
cumulative `completed`, and calls the callback with `(completed, total)` outside any lock; on stop it takes any
remaining bytes and makes the terminal call, then exits. `finish()` sets the stop flag, notifies and awaits the
owner, so the terminal call precedes the transfer's return; a drop guard sets the same flag so error and
cancellation paths still emit it. Each part's body wrapper counts bytes as the HTTP body is polled and feeds the
reporter only the increase over its high-water mark (`fetch_max`), capped at the part payload length. Resume adds
a completed part's length when a matching part is skipped. The owner wraps the callback in `catch_unwind` and sets
a `disabled` flag on panic.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Total `-1` when unknown, `0` when empty | R3, R4 |
| Serialized, monotonic, owner task, no lock held | R2, R8, R10 |
| Terminal callback is not success | R5, R6 |
| Callback cannot corrupt or stall the transfer | R9, R10 |
| Optional and cheap when unset | R1 |
| Resumed upload credits completed parts | R7 |

## Open questions from the intent

All resolved.
- Callback type: an `Arc`'d `Send + Sync` closure; blazer takes a plain func. (R1)
- Resume credit: each completed part is credited as reached, through the normal coalesced callbacks; no dedicated
  callback (blazer `uploadChunk`). (R7)
- Download total: `Content-Length` for a whole object (recommendation; blazer reports `-1`), the available bytes
  for a finite range, `0` for a zero-length range. (R4)

## Areas of concern

1. Delivering callbacks from an owner task makes the terminal call depend on `finish()` or the drop guard running;
   a missed path would lose the terminal call. Owner: Applied AI. Covered by R6 (success, error, cancel, zero-byte).
2. Per-part high-water accounting under retry is easy to get wrong (regression or double count). Owner:
   Applied AI. Covered by R8 and a surviving-mutant gate.
3. A coalescing owner task means callers must not rely on seeing intermediate values or a call count. Owner:
   Applied AI. Stated in What it does not do; covered by R2.
