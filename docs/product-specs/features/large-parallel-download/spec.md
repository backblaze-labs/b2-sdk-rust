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
From: [intent](intent.md) (Felipe Fumero). Status: ready for review.
Covers capability: `large.parallel_download`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: zero-byte download and ordered multipart download with whole-file
checksum.
[Demo evidence](../../live-verification.md#multipart-and-parallel-transfers).

## What it does
Resolves a target (bucket and name, or a file ID) to an immutable file ID and content length, divides the
length into fixed-size ranges, downloads them concurrently with `b2_download_file_by_id` under a semaphore, and
yields the bytes in order. Each chunk passes strict range validation; a whole-file SHA-1 is verified when one is
available.

For a name target the first chunk is a ranged `b2_download_file_by_name` request whose headers pin the file
(`X-Bz-File-Id`) and whose `Content-Range` total (or `Content-Length` of a 200) gives the length; its body is
chunk 0. For a file-ID target one `HEAD` of `b2_download_file_by_id` (no `Range`) gives the length. The
remaining chunks are requested only after the pin is known (blazer [b2/reader.go](https://github.com/Backblaze/blazer/blob/main/b2/reader.go) `pinReady`).

## What it does not do
No resume of a partially written local file across processes, no unordered mode, no seekable-writer sink, no
multi-object batching, no upload (`large-multipart`), no change of download semantics for small files (use
`files-download-content`), no `b2_get_file_info` call.

## Limits & caveats
Peak memory is `concurrency x chunk_size`: blazer recycles a ring of `concurrency` chunk buffers and a chunk is
delivered only once fully received ([b2/reader.go](https://github.com/Backblaze/blazer/blob/main/b2/reader.go) `initFunc`, `Read`). A large file has `contentSha1: none`, so
verification uses `large_file_sha1` info when present and is otherwise unavailable. If the pinned version is
deleted mid-download, the remaining chunks fail with a 404 `ErrorKind::Api`, never with bytes from another
version (blazer [b2/b2.go](https://github.com/Backblaze/blazer/blob/main/b2/b2.go) `NewReader` doc). An empty object returns an empty stream. A name that is hidden or
absent fails on the first request with the server's error.

Sources: blazer [b2/reader.go](https://github.com/Backblaze/blazer/blob/main/b2/reader.go) (`Reader`, `downloadChunk`, `thread`, `initFunc`, `Verify`), [base/base.go](https://github.com/Backblaze/blazer/blob/main/base/base.go)
(`validateRangeResponse`); Go SDK usage guide, "Download files" (ConcurrentDownloads, ChunkSize); Gemini compact
§3.6-§3.7; Core SDKs page §9 (parts at once 4, 20 tries for downloads).

## Requirements

- **R1.** The operation MUST pin the version exactly once, before any by-ID chunk is requested: for a name
  target by the first ranged by-name GET (`Range: bytes=0-<chunk-1>`), reading `X-Bz-File-Id` and the total
  length; for an ID target by one `HEAD` of `b2_download_file_by_id`. Every other chunk MUST be requested by
  that file ID, never by name. A first response with no `X-Bz-File-Id` MUST fail the operation (blazer
  `downloadChunk`: "download response has no file ID to pin"). — Verify:
  `parallel_pins_file_id_and_never_requests_by_name` asserting one successful pin by name or one HEAD,
  zero `b2_get_file_info` calls, and all requests after pinning carry the same ID; pre-pin failures may retry
  by name. Also verify `pin_without_file_id_fails` and `chunk_zero_retry_uses_pinned_id`.
- **R2.** Torn-read safety: if the name's visible version changes during the download, the output MUST remain
  the bytes of the originally resolved version. — Verify: `parallel_download_survives_name_change`.
- **R3.** Chunk ranges MUST be contiguous, non-overlapping, cover `[0, length)` exactly, with the last chunk
  shortened; each is requested with an inclusive `Range: bytes=a-b` ([base/base.go](https://github.com/Backblaze/blazer/blob/main/base/base.go) `mkRange`). — Verify:
  `chunk_ranges_cover_length_exactly` as a property test over lengths and chunk sizes (including exact
  multiples and length < chunk size).
- **R4.** Concurrency MUST be semaphore-bounded: default 4, valid range 1..=32, with out-of-range values
  rejected as `InvalidConfig` (recommendation; blazer coerces `ConcurrentDownloads < 1` to 1 and has no cap).
  The observed peak of in-flight requests MUST NOT exceed the configured bound. — Verify:
  `concurrency_bound_respected` with a mock that records peak concurrent requests, and
  `concurrency_out_of_range_rejected`.
- **R5.** Output MUST be delivered in order regardless of chunk completion order, and memory MUST stay bounded
  to `concurrency` chunk buffers: a worker takes a free buffer before starting a chunk and the buffer is
  returned only after the consumer has drained it (blazer [b2/reader.go](https://github.com/Backblaze/blazer/blob/main/b2/reader.go) `chbuf`, `curChunk`). A chunk is
  delivered only once fully received and validated. — Verify: `out_of_order_completion_yields_ordered_bytes`
  with randomized mock latencies, and `reorder_buffer_never_exceeds_concurrency` (slow first chunk).
- **R6.** Each chunk response MUST pass the strict 200/206 validation of `files-download-content` R4 (the
  shared `validate_range_reply`; a 200 is acceptable only for the offset-0 chunk when its length fits the
  chunk); a nonconforming chunk MUST fail the whole operation with `ErrorKind::StreamIo` carrying the
  `InvalidRangeResponse` source and MUST NOT be retried. — Verify: `bad_chunk_range_fails_whole_download`.
- **R7.** A chunk that fails with a retryable error or a short body MUST be retried independently, re-fetching
  that whole chunk, within the download try budget of `foundation/errors-retries` (20 tries per Core SDKs §9),
  without restarting other chunks (blazer `thread` `redo`, `maxShortReadAttempts`); the chunk's buffer is reset
  before the retry so no partial bytes are delivered. Before pinning, retryable failures may retry by name;
  after headers reveal the ID, every retry including chunk 0 MUST use that ID. A non-retryable error MUST cancel all in-flight chunks and
  surface exactly once (blazer `setErr` records the first error and cancels). — Verify:
  `chunk_retry_is_independent` and `fatal_chunk_error_cancels_siblings`.
- **R8.** When a whole-file SHA-1 is available (`contentSha1`, or `large_file_sha1` info matched
  case-insensitively, taken from a chunk response as in blazer `thread`), the SDK MUST hash bytes in output
  order and verify before returning the final chunk. On mismatch it returns
  `ErrorKind::ChecksumMismatch` in place of the final chunk. Without a usable checksum, verification
  resolves to `Unavailable`. Empty files resolve verification during setup. — Verify:
  `parallel_sha1_resolves_at_advertised_length`, `parallel_sha1_mismatch_withholds_final_chunk`,
  `empty_object_verifies_available_checksum`, and `empty_object_rejects_incorrect_checksum`.
- **R9.** An empty object MUST yield an empty stream: a 416 on the first by-name chunk (blazer `thread`
  `errNoMoreContent`), a 200 with `Content-Length: 0`, or a `HEAD` length of 0 for an ID target, and no by-ID
  chunk request. Chunk size 0 MUST be rejected as `InvalidConfig` (recommendation; blazer coerces `< 1` to the
  10,000,000-byte default). The default chunk size is 10,000,000 bytes (blazer `initFunc`). — Verify:
  `empty_object_no_chunk_requests`, `chunk_size_zero_rejected`, `default_chunk_size_is_ten_million`.
- **R10.** Dropping the output stream or a caller deadline MUST cancel all in-flight chunk tasks; no task may
  outlive the call (blazer `Close`: cancel, then wait). — Verify: `drop_cancels_all_chunks` asserting zero live
  request futures dropped synchronously with the stream.
- **R11.** The optional SSE-C key MUST be sent on the pinning request, the `HEAD` and every chunk (blazer
  `downloadChunk` passes `r.ssec` to both by-name and by-ID calls). — Verify: `parallel_sends_sse_c_on_all_requests`.

## Design

The output stream pins the version, then polls a bounded `FuturesUnordered` of chunk request futures through
the shared download path. Completed chunks enter a `BTreeMap<index, Bytes>` reorder buffer; the stream drains
the next expected index before admitting another chunk. No request task is spawned: dropping the stream drops
all in-flight futures synchronously. Retries use `foundation/errors-retries` per chunk.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Pinned to one file ID | R1, R2 |
| Bounded concurrency and memory | R4, R5 |
| Strict range validation | R6 |
| Defaults (10 MB chunk, 4 workers) | R4, R9 |
| Cancellation | R10 |
| Offline testable | all Verify items via the mock transport |

## Open questions from the intent

- Dot-segment names: Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D2.

All resolved (see the intent for sources):

- Unordered output: ordered only in v1. (R5)
- Resolving ID and length: first by-name ranged GET, or `HEAD` by ID; no `b2_get_file_info`. (R1)
- Defaults: chunk 10,000,000 bytes; concurrency 4, range 1..=32. (R4, R9)
- Seekable-writer sink: out of scope. (What it does not do)

## Areas of concern

1. A by-name chunk request after the pin would silently allow torn reads; R1 is a security-of-integrity gate.
   Owner: Applied AI. Covered by R1/R2 and a surviving-mutant gate.
2. The reorder buffer must stay bounded or a slow first chunk exhausts memory. Owner: Applied AI. Covered by
   R4 and R5.
3. The capability registry lists `b2_get_file_info` for this feature; this spec does not call it (it cannot
   resolve a name, and blazer pins from the download response). Owner: Applied AI. Covered by R1; the registry
   row should be updated by the orchestrator.
