---
type: Spec
title: "Unknown-length stream upload"
description: "Numbered requirements and design for slabbing an unknown-length stream into part-sized buffers with single-upload fallback."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/large-unbound-incremental/intent.md
---

# Spec: Unknown-length stream upload
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `large.unbound_incremental`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: a source of unknown length round-tripped without a whole-file SHA-1
and reported verification unavailable. Explicit bounds and upload-URL renewal remain offline
coverage.
[Demo evidence](../../live-verification.md#multipart-and-parallel-transfers).

## What it does
Reads an unknown-length async stream into part-sized slabs. If the stream ends on the first read with
fewer bytes than the part size, it uploads once with `b2_upload_file`. Otherwise it starts a large file
and uploads each full slab as a numbered part (through the concurrency bound), hashing each slab, and
finishes with the ordered `partSha1Array`.

## What it does not do
No invented whole-file SHA-1 for a single-pass stream; no resume for a source that cannot be re-read
(see `large-resume`); no automatic retry of a single-pass source stream; no disk-backed slab buffer in the first
version; no sources with known size (use `files-upload`); no multi-stream concatenation.

## Limits & caveats
For a single-pass stream without a supplied checksum, `large_file_sha1` is omitted; integrity rests on
per-part SHA-1s checked by B2, and a later download has no whole-file checksum to verify (`contentSha1`
is `none`). A replayable stream without a supplied checksum is prehashed in a bounded-memory pass. EOF on the first
read below one part size is a single upload; a stream of exactly one part size followed by EOF is also a
single upload. A part-sized stream with more data is a large file with at least 2 parts. A stream longer
than 10,000 parts of the chosen size fails when part 10,001 is reached, so pick a part size for the
expected maximum. Peak memory is `concurrency x part size` plus one slab being filled. A failed part is retried from its buffered slab only; a source read error is non-retryable.

Sources: Core SDKs page §9 (part size, checksums), Go SDK usage guide "Stream uploads with io.Reader"
(`Writer.Write`, `ReadFrom`, buffering), wire rules on exact length and large-file checksum. Where the
research and the Core SDKs page disagree, the Core SDKs page wins.

Verified against blazer: a non-seekable source is copied through a per-chunk buffer so the part SHA-1 and
exact `Content-Length` are known before the request (`b2/writer.go` `ReadFrom` falls back to `copyContext`, buffers in
`b2/buffer.go`); only seekable known-size sources stream with `hex_digits_at_end` (`b2/buffer.go:73-95`), so the
unknown-length path never uses it; a stream of at most `ChunkSize` is a single upload and exactly the chunk size
is not a large file (`b2/writer.go:63-70`, Go guide); `large_file_sha1` is written only from a caller-supplied
`Attrs.SHA1` (`b2/writer.go:906-907`), which confirms omitting it for unknown length; a failed part retries from its
buffer with a new part URL (`b2/writer.go:1076-1115`). Rust recommendations, unverified live: the explicit 10,000-part
failure (R9; blazer has no client-side check, B2 rejects part 10,001) and cancelling on a source error by default
(blazer cancels only with `WithCancelOnError`, `b2/writer.go:1039`).

## Requirements

- **R1.** `files().upload(bucket_id, name, UploadStream::new(stream), options)` MUST accept a byte
  `Stream` of unknown length and read it in slabs of the configured part size (default the
  recommended part size from authorize, 100 MB if unknown; minimum 5 MB). — Verify:
  `stream_slabs_match_part_size` with a reader yielding odd-sized chunks.
- **R2.** If EOF is reached before the first slab is full, the SDK MUST perform a single `b2_upload_file`
  with that buffer and SHA-1 and MUST NOT call `b2_start_large_file`. — Verify:
  `stream_short_eof_uses_single_upload`.
- **R3.** If EOF coincides with exactly one full slab, the SDK MUST perform a single upload, not a
  one-part large file. — Verify: `stream_exact_one_part_is_single_upload`.
- **R4.** If a second byte exists after the first full slab, the SDK MUST call `b2_start_large_file` and
  upload the first slab as part 1, then each following slab as parts 2..N. — Verify:
  `stream_over_one_part_starts_large_file` at part size + 1 bytes.
- **R5.** Each slab MUST be uploaded with its own SHA-1 and an exact `Content-Length` (no chunked
  encoding), and the final slab MAY be smaller than the part size. — Verify:
  `stream_part_headers_exact_length_and_sha1` and `stream_final_short_part_allowed`.
- **R6.** `b2_finish_large_file` MUST receive `partSha1Array` in part order. A supplied whole-file SHA-1
  is sent at start; otherwise a replayable source is prehashed in a bounded pass. For a single-pass source
  without a supplied digest, omit `large_file_sha1` and report whole-file verification unavailable.
  Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D7. — Verify:
  `unknown_length_replayable_multipart_hashes_before_start`, `unknown_stream_preserves_caller_supplied_sha1`,
  and `unknown_length_stream_dispatches_single_and_multipart_at_threshold`.
- **R7.** Slab reading MUST be backpressured by the concurrency bound of `large.concurrent_parts`; at most
  `concurrency` slabs plus the one being filled MAY be buffered. — Verify:
  `stream_memory_bounded_by_concurrency` with a counting buffer gauge and a fast reader.
- **R8.** A part failure MUST retry from the buffered slab with a new part upload URL (`large-multipart`
  R6); a source read error MUST abort the upload, call `b2_cancel_large_file` best-effort and return the
  read error, non-retryable. — Verify: `stream_part_retry_from_buffer` and
  `stream_source_error_cancels_and_is_not_retried`.
- **R9.** A stream that would need more than 10,000 parts MUST fail with `InvalidConfig` naming the limit,
  cancel the large file, and not upload part 10,001. — Verify:
  `unknown_stream_part_limit_rejects_part_10001` and
  `unknown_stream_limit_cancels_without_uploading_extra_part` with a mock-sized limit.
- **R10.** Dropping the future MUST stop reading the source, abort in-flight parts and cancel the large
  file. — Verify: `stream_drop_stops_reading_and_cancels`.

## Design

A `SlabReader` wraps the source and fills a pooled `BytesMut` of part size, looping `read` until the slab
is full or EOF. The first slab decides the path: a short or exact-length-with-EOF slab goes to the
`files-upload` single-request path (a peek read of one byte distinguishes "exactly one part" from "more
data"); otherwise a `LargeUpload` job starts and each slab is handed, with its part number and SHA-1, to
the concurrent engine (`large-concurrent-parts`) after a permit is acquired. A fixed pool of
`concurrency + 1` buffers provides the memory bound. File info carries `large_file_sha1` when supplied or
precomputed from a replayable source. The slab
reader and scheduler live in `src/files/large_upload.rs`; the one-shot source is in `src/files/upload.rs`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Whole-file SHA-1 unknown; per-part SHA-1 verifies | R5, R6 |
| Exact `Content-Length`, fully buffered slabs | R5 |
| EOF on first short read means single upload | R2, R3 |
| Same limits as `large.multipart` | R4, R9 |
| Bounded memory | R7 |

## Open questions from the intent

- `large_file_sha1` for unknown length: Resolved: see
  `docs/exec-plans/active/rust-sdk-build/decisions.md` §D7. (R6)
- File-backed slab buffer: resolved, not in the first version; in-memory only (R7). Blazer ships a file buffer; the
  deferral is a recommendation.

## Areas of concern

1. The "exactly one part then EOF" boundary: an off-by-one creates an invalid one-part large file. Owner:
   Applied AI. Covered by R3 and R4 and a surviving-mutant gate.
2. Missing whole-file checksum weakens end-to-end verification for streamed uploads. Owner: Applied AI.
   Documented in Limits & caveats and R6; callers needing it should use a seekable source.
3. Memory use at high concurrency with large parts. Owner: Applied AI. Covered by R7.
