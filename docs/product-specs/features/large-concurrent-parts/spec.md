---
type: Spec
title: "Bounded concurrent part upload"
description: "Numbered requirements and design for semaphore-bounded parallel part upload with cancellation and a memory ceiling."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/large-concurrent-parts/intent.md
---

# Spec: Bounded concurrent part upload
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `large.concurrent_parts`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: two concurrent parts preserved order and checksum. The concurrency
cap and abort behavior remain offline coverage.
[Demo evidence](../../live-verification.md#multipart-and-parallel-transfers).

## What it does
Runs the part uploads of `large.multipart` concurrently, bounded by a semaphore (default 4, range 1 to
32). Each in-flight part owns its buffer and its own part upload URL. The first unrecoverable error aborts
the remaining parts and cancels the large file; on success the ordered SHA-1 array is passed to finish.

## What it does not do
No new endpoints or protocol rules (those are `large-multipart`); no resume (`large-resume`); no
adaptive or auto-tuned concurrency; no bandwidth throttling; no parallel download
(`large-parallel-download`); no cross-file concurrency limit (callers bound concurrent uploads
themselves).

## Limits & caveats
Concurrency must be 1 to 32; the default is 4. Peak memory for part buffers is `concurrency x part size`:
at the 100 MB default part size and concurrency 4 that is 400 MB, and at 32 it is 3.2 GB. Large part sizes
with high concurrency can exhaust memory; callers choose both. Unknown-length sources additionally
may retain one lookahead slab, as specified in `large-unbound-incremental` R7. Parts complete out of
order, but the finish call is always ordered. Upload URLs are not shared between in-flight parts.

Sources: Core SDKs page §9 (parts at once, a small pool such as 4), the Go SDK usage guide
(`ConcurrentUploads`), Gemini §3.2 (bounded concurrency, cancellation safety). Where the research and the
Core SDKs page disagree, the Core SDKs page wins.

Verified against blazer: each worker holds its own part URL (`b2/writer.go:638-650`, `uploadChunk`); results are
recorded by part index so finish is ordered (`base/base.go` `FinishLargeFile`); a failed part gets a fresh part URL
that later parts keep (`b2/writer.go:1076-1115`, `docs/b2-contracts.md` Retries). Corrected: blazer's
`ConcurrentUploads` default is 1, not 4 (`b2/writer.go:638-641`); 4 is the Core SDKs recommendation. Blazer has no
upper cap; the 1..=32 range is a recommendation (blazer silent, unverified live).

## Requirements

- **R1.** The upload options MUST expose `concurrency` with default 4; a value of 0 or above 32 MUST fail
  with `InvalidConfig` before any request. — Verify: `concurrency_default_is_4` and
  `concurrency_rejects_0_and_33_accepts_1_and_32`.
- **R2.** At most `concurrency` parts MUST be in flight at any instant, enforced by a
  `tokio::sync::Semaphore` whose permit is acquired before the part is read from the source. — Verify:
  `concurrency_never_exceeds_bound`, a mock transport that records peak simultaneous `b2_upload_part`
  calls with 40 parts at concurrency 3 and asserts peak is 3.
- **R3.** Peak buffered bytes MUST NOT exceed `concurrency x part size`; the buffer is released when the
  part finishes or fails. For unknown-length streams the additional lookahead slab is governed by
  `large-unbound-incremental` R7. — Verify: `blocked_parts_apply_backpressure_to_known_and_unknown_sources`
  and `unknown_concurrency_one_buffers_at_most_one_lookahead_slab`.
- **R4.** With `concurrency = 1` the upload MUST be equivalent to the sequential protocol. — Verify:
  `concurrency_1_matches_sequential_request_order`.
- **R5.** Part results MUST be recorded by part number so `b2_finish_large_file` receives `partSha1Array`
  in order regardless of completion order. — Verify: `concurrent_out_of_order_completion_orders_finish`
  where the mock delays low part numbers.
- **R6.** The first unrecoverable part error MUST abort all other in-flight and pending parts, call
  `b2_cancel_large_file` best-effort and return that first error; later errors from aborted tasks MUST be
  discarded. — Verify: `concurrent_part_failure_aborts_siblings_and_cancels`.
- **R7.** Dropping the upload future (caller cancellation or deadline) MUST abort every spawned part task
  and cancel the large file; no task may outlive the call. — Verify: `concurrent_drop_aborts_all_tasks`
  asserting no mock request starts after the drop.
- **R8.** Each in-flight part MUST use its own upload URL, and per-part retry (`large-multipart` R6) MUST
  hold its permit across retries so the bound is never exceeded by retries. — Verify:
  `concurrent_retry_keeps_permit_and_bound`.
- **R9.** The final file and checksums MUST be identical to those of a sequential upload of the same
  input. — Verify: property test `concurrent_equals_sequential_result` over random sizes and
  concurrencies on the mock transport.
- **R10.** All spawned futures MUST be `Send + 'static` and the upload future `Send`. — Verify: a
  compile-time `assert_send` test calling the concurrent upload inside `tokio::spawn`.

## Design

`upload_parts` creates a `Semaphore::new(concurrency)` and a `tokio::task::JoinSet`. The planner yields
`PartSpec`s; for each, the loop awaits `acquire_owned()` (so the reader never runs ahead of the bound),
reads and hashes the slice into a part buffer, then spawns a task that owns the permit and buffer, uploads
the part with its own URL and returns `(number, Sha1Digest)`. The loop also drains `join_next()` to
surface the first error promptly. On error, `JoinSet::abort_all` runs and the large file is cancelled. A
guard in the job aborts the set if the future is dropped. Results fill a `Vec<Option<Sha1Digest>>`
indexed by part number. The option lives in `src/files/upload.rs`; the scheduler and abort guard live in `src/files/large_upload.rs`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Default 4, range 1..=32 | R1 |
| Peak RAM = concurrency x part size | R2, R3 |
| Read only after a permit (backpressure) | R2 |
| Cancellation safe | R6, R7 |
| Same result as sequential | R4, R5, R9 |

## Open questions from the intent

- Adaptive default: resolved, no; fixed default 4, memory formula documented (R1, R3). Default 4 follows the Core
  SDKs page; blazer defaults to 1, a documented deviation.
- `JoinSet` versus `buffer_unordered`: resolved, `JoinSet` plus semaphore for explicit abort (R6, R7). Blazer
  silent on the Rust primitive.

## Areas of concern

1. Task leaks after an error or drop would keep uploading and billing parts. Owner: Applied AI. Covered by
   R6 and R7.
2. A permit released before the buffer is dropped, or held per retry incorrectly, breaks the memory bound.
   Owner: Applied AI. Covered by R3 and R8.
3. Account-level connection and 429 pressure at high concurrency. Owner: Applied AI. Retry with
   Retry-After (errors-retries) absorbs it; callers lower the bound.
