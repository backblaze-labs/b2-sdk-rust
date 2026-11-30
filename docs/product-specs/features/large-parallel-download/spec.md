---
type: Spec
title: "Parallel ranged download of a large file"
description: "Numbered requirements and design for bounded parallel ranged download pinned to one file ID."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/large-parallel-download/intent.md
---

# Spec: Parallel ranged download of a large file
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `large.parallel_download`.

## What it does
Resolves a target (bucket and name, or a file ID) to an immutable file ID and content length via
`b2_get_file_info`, divides the length into fixed-size ranges, downloads them concurrently with
`b2_download_file_by_id` under a semaphore, and yields the bytes in order. Each chunk passes strict range
validation; a whole-file SHA-1 is verified when one is available.

## What it does not do
No resume of a partially written local file across processes, no unordered mode, no multi-object batching, no
upload (`large-multipart`), no change of download semantics for small files (use `files-download-content`).

## Limits & caveats
Peak memory is `concurrency x chunk_size` plus ordering buffers; the reorder window is bounded by the same
semaphore. A large file has `contentSha1: none`, so verification uses `large_file_sha1` info when present and is
otherwise unavailable. If the pinned version is deleted mid-download, the remaining chunks fail with a typed
`NotFound`, never with bytes from another version. An empty object returns an empty stream without chunk
requests.

Sources: Go SDK usage guide, "Download files" (ConcurrentDownloads, ChunkSize); Gemini compact §3.6-§3.7;
Core SDKs page §9 (parts at once 4, 20 tries for downloads).

## Requirements

- **R1.** The operation MUST call `b2_get_file_info` exactly once up front to obtain `fileId` and
  `contentLength`, and MUST issue every chunk request to `b2_download_file_by_id` with that `fileId`, never by
  name. — Verify: `parallel_pins_file_id_and_never_requests_by_name` asserting one get-info call and all chunk
  URLs carry the same ID.
- **R2.** Torn-read safety: if the name's visible version changes during the download, the output MUST remain
  the bytes of the originally resolved version. — Verify: `parallel_download_survives_name_change`.
- **R3.** Chunk ranges MUST be contiguous, non-overlapping, cover `[0, length)` exactly, with the last chunk
  shortened; each is requested with an inclusive `Range: bytes=a-b`. — Verify:
  `chunk_ranges_cover_length_exactly` as a property test over lengths and chunk sizes (including exact
  multiples and length < chunk size).
- **R4.** Concurrency MUST be semaphore-bounded: default 4, valid range 1..=32, with out-of-range values
  rejected as `InvalidConfig`. The observed peak of in-flight requests MUST NOT exceed the configured bound. —
  Verify: `concurrency_bound_respected` with a mock that records peak concurrent requests, and
  `concurrency_out_of_range_rejected`.
- **R5.** Output MUST be delivered in order regardless of chunk completion order, with a reorder buffer bounded
  to `concurrency` chunks. — Verify: `out_of_order_completion_yields_ordered_bytes` with randomized mock
  latencies.
- **R6.** Each chunk response MUST pass the strict 200/206 validation of `files-download-content` R4; a
  nonconforming chunk MUST fail the whole operation with `InvalidRangeResponse`. — Verify:
  `bad_chunk_range_fails_whole_download`.
- **R7.** A chunk that fails with a retryable error MUST be retried independently (20 tries per Core SDKs §9)
  without restarting other chunks; a non-retryable error MUST cancel all in-flight chunks and surface once. —
  Verify: `chunk_retry_is_independent` and `fatal_chunk_error_cancels_siblings`.
- **R8.** When a whole-file SHA-1 is available (`contentSha1`, or `large_file_sha1` info), the SDK MUST hash
  bytes in output order and return `ChecksumMismatch` at the end on mismatch; otherwise it reports
  `verification: Unavailable`. — Verify: `parallel_sha1_verified_in_order` and `parallel_sha1_unavailable`.
- **R9.** An empty object MUST yield an empty stream with no chunk requests; chunk size 0 MUST be rejected. —
  Verify: `empty_object_no_chunk_requests`, `chunk_size_zero_rejected`.
- **R10.** Dropping the output stream or a caller deadline MUST cancel all in-flight chunk tasks; no task may
  outlive the call. — Verify: `drop_cancels_all_chunks` asserting zero live tasks after drop.

## Design

A coordinator task pulls chunk indices from a counter, acquires a `tokio::sync::Semaphore` permit per chunk,
and spawns a request through the shared download path of `files-download-by-id`. Completed chunks enter a
`BTreeMap<index, Bytes>` reorder buffer; the output stream drains the next expected index. Tasks live in a
`JoinSet` tied to the stream's lifetime so drop aborts them. Chunk-size default is the cached
`recommendedPartSize` (100 MB if unknown). Retries use the `foundation/errors-retries` executor per chunk.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Pinned to one file ID | R1, R2 |
| Bounded concurrency and memory | R4, R5 |
| Strict range validation | R6 |
| Cancellation | R10 |
| Offline testable | all Verify items via the mock transport |

## Open questions from the intent

- Unordered output: resolved — ordered only in v1. (R5)

## Areas of concern

1. A by-name chunk request would silently allow torn reads; R1 is a security-of-integrity gate. Owner: Applied
   AI. Covered by R1/R2 and a surviving-mutant gate.
2. The reorder buffer must stay bounded or a slow first chunk exhausts memory. Owner: Applied AI. Covered by
   R4 and R5.
