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
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `client.progress`.

## What it does
Lets a caller attach a progress callback to a single upload or download. The callback receives
`(done: u64, total: i64)`; `total` is `-1` when unknown. Uploads report bytes sent (including parts credited from
a resumed upload); downloads report bytes delivered. Callbacks for one transfer are serialized, monotonic, and end
with a terminal call.

## What it does not do
Does not prove success: the terminal callback also fires after a failure or cancellation. Does not aggregate
across transfers. Does not provide throttling, rate limiting, or cancellation through the callback. Does not
report retried bytes twice (a retry restarts a part's count; `done` never decreases).

## Limits & caveats
`total = -1` for unbounded-stream uploads and downloads with no `Content-Length`. Always check the transfer's
returned `Result`. Do not call the same transfer's close/finish from within its callback (it would deadlock the
serialization). Keep callbacks short: they run on the transfer's task. A panic in the callback is caught,
logged without payload, and disables further callbacks for that transfer; the transfer itself continues.

## Requirements

- **R1.** Upload and download builders MUST accept an optional `progress(Fn(u64, i64) + Send + Sync + 'static)`
  callback; when unset there is no per-chunk overhead beyond a branch. — Verify: `progress_is_optional_and_unset_by_default`.
- **R2.** Callbacks for one transfer MUST be serialized (never concurrent) even when parts upload concurrently,
  and `done` MUST be non-decreasing. — Verify: `concurrent_part_uploads_report_serialized_monotonic_progress`
  (4 parallel parts; an atomic in-callback guard detects overlap).
- **R3.** An upload with known length MUST report that length as `total`; a stream upload of unknown length
  MUST report `-1`. — Verify: `known_and_unknown_totals`.
- **R4.** A download MUST report `Content-Length` (or the ranged length) as `total`, and `-1` when absent. —
  Verify: `download_total_from_content_length_or_minus_one`.
- **R5.** The final reported `done` for a fully successful transfer MUST equal the byte count transferred. —
  Verify: `terminal_done_equals_bytes_on_success`.
- **R6.** A terminal callback MUST be emitted on failure and cancellation as well as success, so the terminal
  callback alone does not imply success. — Verify: `terminal_callback_fires_on_error_and_cancel_and_result_is_err`.
- **R7.** A resumed multipart upload MUST credit bytes of already-completed parts in the first callback before
  uploading remaining parts. — Verify: `resume_credits_completed_parts` (3 parts, part 1 completed: first
  callback `done >= part1_len`; only parts 2-3 are uploaded).
- **R8.** A retried part or request MUST NOT make `done` decrease or double-count. — Verify:
  `retry_does_not_regress_or_double_count`.
- **R9.** A panicking callback MUST NOT abort the transfer or poison the client. — Verify:
  `panicking_callback_does_not_fail_transfer`.

## Design

A `ProgressReporter` wraps `Arc<dyn Fn(u64, i64) + Send + Sync>` plus an internal `Mutex<State>` (done, total,
terminal flag). Producers (the upload body wrapper and the download stream adapter) call `reporter.add(n)`;
`add` takes the mutex, bumps `done`, and invokes the callback while holding it, which gives serialization and
monotonicity. A body wrapper counts bytes as the HTTP body is polled; for multipart, each part's wrapper feeds
the same reporter, and a retry rewinds that part's contribution through `reporter.rollback_part` held in a
per-part high-water mark so `done` is the sum of per-part maxima. `finish()` emits the terminal call exactly
once, from a drop guard so it fires on error and cancellation. Resume adds the completed-parts credit before
the first part starts. Callback panics are caught with `catch_unwind` and set a `disabled` flag.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Total `-1` when unknown | R3, R4 |
| Serialized, monotonic | R2, R8 |
| Terminal callback is not success | R5, R6 |
| Callback cannot corrupt the transfer | R9 |
| Optional and cheap when unset | R1 |
| Resumed upload credits completed parts | R7 |

## Open questions from the intent

- Callback type: resolved — an `Arc`'d `Send + Sync` closure. (R1)
- Resume credit: resolved — one initial callback with the completed bytes. (R7)

## Areas of concern

1. Holding a mutex across a user callback can deadlock if the callback re-enters the transfer. Owner: Applied AI.
   Documented in Limits & caveats; covered by R2.
2. Per-part high-water accounting under retry is easy to get wrong (regression or double count). Owner:
   Applied AI. Covered by R8 and a surviving-mutant gate.
