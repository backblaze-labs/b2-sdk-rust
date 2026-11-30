---
type: Spec
title: "Compose a large file from uploaded and copied parts"
description: "Numbered requirements and design for composing a large file from ordered copy and upload parts."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/large-compose-mixed/intent.md
---

# Spec: Compose a large file from uploaded and copied parts
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `large.compose_mixed`.
Build status: DEFERRED. This spec is complete; implementation is scheduled later.

## What it does
Validates an ordered part list, calls `b2_start_large_file`, fills each part number with `b2_copy_part`
(server-side, optional inclusive byte range) or `b2_upload_part` (caller bytes with SHA-1), then calls
`b2_finish_large_file` with the ordered part SHA-1 array. On any failure or cancellation it calls
`b2_cancel_large_file` so no unfinished output is left.

## What it does not do
No SSE-C option (none in the high-level API), no resume of an interrupted compose (`large-resume` covers
uploads), no sync, no per-copy Object Lock parameters, no cross-account copy, no atomic overwrite guarantee
beyond B2's new-version semantics.

## Limits & caveats
2 to 10,000 parts. Every non-final part is at least 5,000,000 bytes and each part is at most 5,000,000,000
bytes. Known uploaded and ranged-copy sizes total at most 10 TB. Copied ranges may overlap. The size of a
final whole-file copy is unknown locally, so B2 validates its limits after the large file starts. A lost
response on finish can leave an extra version. Uploaded-part buffering is bounded by platform memory and the
part size.

Sources: Go SDK usage guide, "Compose a large file from uploaded and copied parts"; Core SDKs page §9 and the
fact-sheet large-file limits.

## Requirements

- **R1.** `compose` MUST reject fewer than 2 or more than 10,000 parts locally with `InvalidConfig` before any
  request. — Verify: `compose_part_count_bounds` (1, 2, 10000, 10001 parts).
- **R2.** Every non-final part with a locally known size MUST be at least 5,000,000 bytes and every part with a
  known size at most 5,000,000,000 bytes; violations MUST be rejected locally. A final whole-file copy of unknown
  size MUST be allowed and left for B2 to validate. — Verify: `compose_part_size_bounds` and
  `compose_final_unknown_copy_allowed`.
- **R3.** The sum of known part sizes MUST NOT exceed 10,000,000,000,000 bytes, using checked arithmetic. —
  Verify: `compose_total_bound_checked_overflow`.
- **R4.** The SDK MUST call `b2_start_large_file` once with the output file name and attributes (content type,
  info, retention, legal hold), then process part numbers `1..=n` in order of the input list. — Verify:
  `compose_calls_in_expected_order` asserting the endpoint sequence.
- **R5.** A copy part MUST call `b2_copy_part` with `sourceFileId`, `largeFileId`, `partNumber` and, when a
  range is given, an inclusive `range` of the form `bytes=a-b`; overlapping ranges across parts MUST be
  accepted. — Verify: `copy_part_request_body_and_overlap`.
- **R6.** An upload part MUST obtain `b2_get_upload_part_url`, send the exact `Content-Length` and
  `X-Bz-Content-Sha1`, and on upload failure discard the URL and fetch a new one (up to 5 attempts) without
  re-authorizing. — Verify: `upload_part_renews_url_on_failure`.
- **R7.** `b2_finish_large_file` MUST receive `partSha1Array` in part order, using the SHA-1 reported by each
  copy or upload response. On a timeout followed by 400, the SDK MUST call `b2_get_file_info` and return
  success if the file is finalized. — Verify: `finish_sha1_array_ordered` and `finish_timeout_reconciles`.
- **R8.** There MUST be no SSE-C parameter on `compose`; the API surface MUST NOT accept one. — Verify:
  `compose_has_no_sse_c_option` (a compile-fail doc test).
- **R9.** On any error or caller cancellation, the SDK MUST call `b2_cancel_large_file` on a fresh bounded
  context (default 30s), and when cleanup also fails MUST return both errors. — Verify:
  `compose_cancels_on_error`, `compose_cancels_after_caller_cancel`, `compose_reports_cleanup_failure`.
- **R10.** Parts MAY be processed with bounded concurrency (default 4, 1..=32); finish MUST still order results
  by part number. — Verify: `compose_parallel_parts_finish_ordered`.

## Design

A `ComposePart` enum has `Copy { source_file_id, range: Option<ByteRange> }` and `Upload { reader, len }`.
`validate_layout` is a pure function (count, sizes, checked total) tested without I/O. The execution reuses
the part scheduler of `large-concurrent-parts` and the copy primitive of `files-server-side-copy`, and the
upload-URL renewal and finish reconciliation of `foundation/errors-retries`. Cleanup runs from a drop-safe
guard that spawns the cancel on a fresh `tokio` timeout scope.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Part count and size limits | R1, R2, R3 |
| Overlapping copies allowed | R5 |
| No SSE-C | R8 |
| Cancel on failure, fresh context | R9 |
| Offline testable | all Verify items via the mock transport |

## Open questions from the intent

- Unknown-size final copy: resolved — allowed, validated by B2. (R2)

## Areas of concern

1. Orphaned unfinished large files accrue storage cost; the cancel path must run on cancellation and panic.
   Owner: Applied AI. Covered by R9.
2. The build is deferred, so the part scheduler and copy primitive it depends on must keep their interfaces
   stable. Owner: Applied AI.
