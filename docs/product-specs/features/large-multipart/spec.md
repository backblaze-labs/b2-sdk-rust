---
type: Spec
title: "Large-file multipart upload"
description: "Numbered requirements and design for the start, part upload, finish and cancel protocol with ordered part SHA-1s."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/large-multipart/intent.md
---

# Spec: Large-file multipart upload
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `large.multipart`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: listed part size and digest, complete byte round trip and whole-file
SHA-1. Default part-size selection, failure cancellation and lost-finish reconciliation remain
unverified live.
[Demo evidence](../../live-verification.md#multipart-and-parallel-transfers).

## What it does
Starts a large file with `b2_start_large_file`, splits the source into parts, uploads each part with
`b2_get_upload_part_url` and `b2_upload_part` (SHA-1 per part), finishes with `b2_finish_large_file` and
the ordered `partSha1Array`, and cancels an unfinished upload with `b2_cancel_large_file`. It records a supplied or precomputed whole-file SHA-1 as `large_file_sha1` when available;
a single-pass source without one omits it and reports whole-file verification unavailable.

## What it does not do
No separate concurrent-upload entry point (`large-concurrent-parts` uses the same executor); no resume of an unfinished
upload (`large-resume`); no unknown-length streaming (`large-unbound-incremental`); no server-side copy
parts (`large-compose-mixed`); no single-request upload (`files-upload`); no progress callback.

## Limits & caveats
Large file size is 5 MB to 10 TB, with 2 to 10,000 parts and no gaps. Every part except the last is at
least 5 MB and at most 5 GB. B2 returns `contentSha1: none` for a large file, so downloads can verify with
`large_file_sha1` from file info when available. Part size defaults to the recommended part size from authorize (100 MB
if unknown). The SDK buffers up to the configured in-flight concurrency times the part size; caller-provided
chunks may use additional memory. A file of exactly the part size is a
single upload, not a one-part large file. File info is limited to 10 entries, and `large_file_sha1` counts toward them. Uncancelled unfinished large files keep billable parts.

Sources: Core SDKs page §9 (part sizes, checksums, retries), the Go SDK usage guide "Upload files" and
compose limits, wire rules "Sizes" and "Large-file checksum". Where the research and the Core SDKs page
disagree, the Core SDKs page wins.

Verified against blazer: start body `bucketId`, `fileName`, `contentType`, `fileInfo` and finish body `fileId`,
`partSha1Array` (`internal/b2types/b2types.go:321-370`); `X-Bz-Part-Number`, exact `Content-Length`,
`X-Bz-Content-Sha1` on parts (`base/base.go:1749-1790`); part ceiling 5e9 (`base/base.go:1583`), minimum 5e6 and
numbers 1 to 10000 (`docs/b2-contracts.md` Large files; `b2/compose.go:125`); 10 TB (`b2/compose.go:205`); file of
exactly `ChunkSize` is a single upload (`b2/writer.go:63-70`); finish orders hashes by part index
(`base/base.go` `FinishLargeFile`); `large_file_sha1` is written to start info from caller `Attrs.SHA1`
(`b2/writer.go:906`) and read back in place of `none` on download (`base/base.go:2233`). Recommendations where
blazer is silent or differs: default part size from authorize (blazer fixes 1e8); cancel on every failure by default
(blazer cancels only with the opt-in `WithCancelOnError`, `b2/writer.go:1039`); finish reconciliation (R9); computing
`large_file_sha1` for the caller.

## Requirements

- **R1.** `files().upload(bucket, name, body, options)` MUST call `b2_start_large_file` with bucket id, name, content type and
  file info (raw JSON strings; percent-encoding applies to upload headers and URLs, not JSON bodies)
  and use the returned `fileId` for all
  later calls. — Verify: `large_start_sends_name_info_and_type` on the mock transport. See the
  [native API string encoding rules](https://www.backblaze.com/docs/cloud-storage-native-api-string-encoding).
- **R2.** Part boundaries MUST be fixed by the configured part size (default: recommended part size from
  authorize, 100 MB if unknown; minimum 5 MB); configuration below 5 MB MUST fail with `InvalidConfig`
  before any request. — Verify: `large_rejects_part_size_below_5mb` and `large_default_part_size_from_session`.
- **R3.** The part count MUST be between 2 and 10,000 and parts MUST be numbered 1..=N without gaps; a
  known source that would exceed 10,000 parts at the chosen size MUST fail with `InvalidConfig` and name
  the size needed, and a known size above 10 TB MUST fail. — Verify: `large_part_count_limits` at 1, 2,
  10,000 and 10,001 parts and `large_rejects_over_10tb`.
- **R4.** Every non-final part MUST be at least 5 MB and at most 5 GB; the final part MAY be smaller. —
  Verify: `large_part_sizes_non_final_minimum` over a table of source sizes including exact multiples.
- **R5.** Each part MUST be uploaded with `b2_get_upload_part_url` then `b2_upload_part`, with
  `X-Bz-Part-Number`, an exact `Content-Length`, no chunked encoding and `X-Bz-Content-Sha1` of that
  part; a part SHA-1 mismatch response MUST NOT be retried silently. — Verify: `large_part_headers` and
  `large_part_sha1_mismatch_is_error`.
- **R6.** On a retryable part failure the SDK MUST discard the part upload URL, get a new one (at most 5
  attempts) and retry the part (up to 20 tries), and MUST NOT call `b2_authorize_account`. — Verify:
  `large_part_503_gets_new_part_url_no_reauthorize`.
- **R7.** `b2_finish_large_file` MUST receive `partSha1Array` in part-number order, equal in length to the
  part count. — Verify: `large_finish_orders_part_sha1s` with parts completed out of order in the mock.
- **R8.** Include a caller-supplied whole-file SHA-1, or compute one in a bounded-memory pass over a
  replayable source, as `large_file_sha1` at start. For a single-pass source without a supplied SHA-1,
  omit that field, upload normally with per-part checksums, and report whole-file verification as
  unavailable. A digest, when included, counts toward the 10-entry limit; `contentSha1: none` is not a
  valid digest. Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D7. — Verify:
  `known_nonreplayable_large_source_uploads_without_inventing_checksum`,
  `upload_above_threshold_finishes_two_parts_in_order`, and caller-supplied checksum tests.
- **R9.** Follow `foundation/errors-retries` R9 on a finish timeout. Retry the same ordered part
  SHA-1s, then look up the file on HTTP 400. A matching ID, finalized action, and expected length
  are required. For a self-started upload with `contentSha1: "none"`, matching stored
  `large_file_sha1` permits reconciliation but reports whole-file verification as Unavailable. For a resumed upload, the lookup requires a matching
  service-verified digest. A 404 or inconclusive lookup preserves the original timeout. Other
  lookup errors propagate. — Verify: the `multipart_finish_*` tests.
- **R10.** When cleanup is enabled, on an unrecoverable error or caller cancellation the SDK MUST
  attempt to cancel an upload that has not entered an ambiguous finish. The SDK MUST NOT send
  `b2_cancel_large_file` or attach an unfinished-file ID after an unresolved finish. Cleanup
  failure MUST NOT mask the original error. Drop cancellation before finish requires the Tokio
  runtime captured at start to remain running. — Verify:
  `large_failure_cancels_upload` and `large_cancel_failure_does_not_mask_error`.

## Design

A `LargeUpload` job owns the started `fileId`, a part planner and the retry executor. The planner turns
`(source length, part size)` into numbered `PartSpec { number, offset, len }` and enforces R2 to R4 before
the first request. Each part reads its slice from a seekable source (or a buffered slab; see
`large-unbound-incremental`), hashes it, fetches a part upload URL and sends it. A `Vec<Option<Sha1Digest>>`
indexed by part number feeds the ordered finish call.

This capability uses the same bounded concurrent part-upload executor as `large-concurrent-parts`,
with a configurable concurrency limit (default four). The job uses a drop
guard that spawns a best-effort cancel if the future is dropped before finish. Code lives in `src/files/large_upload.rs` behind the existing `FilesClient::upload` entry point.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| 5 MB to 10 TB; 2 to 10,000 parts; part size limits | R2, R3, R4 |
| Part size default and minimum | R2 |
| `contentSha1: none`; `large_file_sha1` in info | R8 |
| Part SHA-1 and exact `Content-Length` | R5 |
| No reauthorize on part failure | R6 |
| Cancel abandoned uploads | R10 |

## Open questions from the intent

- Upload and part-upload endpoint host policy: Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D1.

- Whole-file SHA-1 timing and single-pass sources: Resolved: see
  `docs/exec-plans/active/rust-sdk-build/decisions.md` §D7. (R8)
- Finish reconciliation: resolved, the rule is in errors-retries and this spec requires the behavior (R9).
  Source: Core SDKs page. Reconciliation remains offline coverage.

## Areas of concern

1. A wrong part-number or `partSha1Array` order produces a corrupt file that B2 may accept. Owner:
   Applied AI. Covered by R7's out-of-order test and a surviving-mutant gate.
2. Abandoned unfinished large files keep billable storage. Owner: Applied AI. Covered by R10.
3. Reporting `none` as a checksum could make verification pass vacuously. Owner: Applied AI. Covered by R8.
