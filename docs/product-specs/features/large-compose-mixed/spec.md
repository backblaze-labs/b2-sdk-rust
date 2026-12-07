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
From: `docs/product-specs/features/large-compose-mixed/intent.md` (Felipe Fumero). Status: ready for review.
Covers capability: `large.compose_mixed`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: upload–copy–upload retained exact order, length and whole-file SHA-1.
[Demo evidence](../../live-verification.md#multipart-and-parallel-transfers).

## What it does
Validates an ordered part list, calls `b2_start_large_file`, fills each part number in order with
`b2_copy_part` (server-side, optional inclusive byte range) or `b2_upload_part` (caller bytes with SHA-1), then
calls `b2_finish_large_file` with the ordered part SHA-1 array. On an observed failure or cooperative cancellation it attempts and awaits `b2_cancel_large_file`.
On drop or panic, cleanup is best effort and requires a runtime that remains alive.

## What it does not do
No SSE-C option (none in the high-level API; the output uses the bucket default encryption), no resume of an
interrupted compose (`large-resume` covers uploads), no sync, no per-copy Object Lock parameters (Object Lock
retention and legal hold apply to the output only), no cross-account copy, no part concurrency in v1, no atomic
overwrite guarantee beyond B2's new-version semantics.

## Limits & caveats
2 to 10,000 parts. Every non-final part is at least 5,000,000 bytes and each part is at most 5,000,000,000
bytes. Known uploaded and ranged-copy sizes total at most 10,000,000,000,000 bytes (10 TB); a whole-file copy
is checked once the copy response supplies its length. Copied ranges may overlap. A non-final copied
part needs a range. Only the final part may copy a whole source. A lost finish response with
inconclusive identity leaves the outcome unknown. A caller retry in that case can create another
version. An uploaded part is spooled to a temporary file, so its size is bounded by disk space (blazer [blazer compose](https://github.com/backblaze/blazer/blob/master/b2/compose.go) `uploadComposePart`).

Sources: blazer [blazer compose](https://github.com/backblaze/blazer/blob/master/b2/compose.go) (`Compose`, `ComposePart.validate`, `parseComposeRange`,
`validateComposeTotalSize`, `uploadComposePart`), [blazer base](https://github.com/backblaze/blazer/blob/master/base/base.go) (`CopyPart`), [blazer wire types](https://github.com/backblaze/blazer/blob/master/internal/b2types/b2types.go)
(`CopyPartRequest`, `StartLargeFileRequest`, `FinishLargeFileRequest`), [blazer writer](https://github.com/backblaze/blazer/blob/master/b2/writer.go)
(`uploadPartWithReupload`); Go SDK usage guide, "Compose a large file from uploaded and copied parts"; Core
SDKs page §9 and the fact-sheet large-file limits.

## Requirements

- **R1.** `compose` MUST reject fewer than 2 or more than 10,000 parts locally with `InvalidConfig` before any
  request. — Verify: `compose_part_count_bounds` (1, 2, 10000, 10001 parts).
- **R2.** Part validation MUST run locally before `b2_start_large_file`, matching blazer `ComposePart.validate`:
  an uploaded part needs a positive known size, no copy source or range, size <= 5,000,000,000 and (when
  non-final) size >= 5,000,000; a copied part needs a source file ID and no upload size; a copied part with a
  range needs `bytes=<a>-<b>` with decimal `a <= b` fitting 63 bits, a length (`b - a + 1`) <= 5,000,000,000 and
  (when non-final) >= 5,000,000; a non-final copied part with no range MUST be rejected; a final copied part
  with no range (whole source, unknown size) MUST be allowed and left for B2 to validate. The error names the
  1-based part index. — Verify: `compose_part_size_bounds`, `compose_layout_boundaries_are_checked_without_requests`,
  `compose_final_unknown_copy_allowed`.
- **R3.** The sum of known part sizes (uploaded sizes and range lengths; whole-file copies excluded) MUST NOT
  exceed 10,000,000,000,000 bytes, checked as `size > max - total` without overflow. — Verify:
  `compose_total_bound_checked_overflow`.
- **R4.** The SDK MUST call `b2_start_large_file` once with `bucketId`, `fileName`, `contentType` (default
  `application/octet-stream` when none is given), `fileInfo` built from caller attributes (SHA-1 stored as
  `large_file_sha1`, last-modified as `src_last_modified_millis`), optional `fileRetention` and `legalHold`, and
  no `serverSideEncryption`; then process part numbers `1..=n` strictly in the input order. A nil attribute or
  nil retention option MUST be rejected before any request. — Verify: `compose_calls_in_expected_order_and_finishes_with_ordered_hashes` and `compose_sends_caller_file_info_on_start`
  asserting the endpoint sequence and the start body.
- **R5.** A copy part MUST call `b2_copy_part` with JSON `sourceFileId`, `largeFileId`, `partNumber` and, when a
  range is given, `range` of the form `bytes=a-b` (inclusive); overlapping ranges across parts MUST be accepted.
  The response MUST be checked: `fileId == largeFileId`, `partNumber` matches, `0 < contentLength <=
  5,000,000,000` and `contentSha1` non-empty (blazer [blazer base](https://github.com/backblaze/blazer/blob/master/base/base.go) `CopyPart`), and, when a range was given,
  `contentLength` MUST equal `b - a + 1`, else the compose fails (blazer `Compose`). — Verify:
  `compose_calls_in_expected_order_and_finishes_with_ordered_hashes`, `compose_overlapping_copy_ranges_repeat_source_bytes`, and `copy_part_inconsistent_response_fails`.
- **R6.** An upload part MUST read exactly its declared size from the source (a short source fails the compose),
  spool it to a temporary file while computing its SHA-1, obtain `b2_get_upload_part_url` once and reuse it for
  later parts, send the exact `Content-Length` and `X-Bz-Content-Sha1`, and on a retryable upload failure
  discard the URL and fetch a new one (up to 5 attempts, per `foundation/errors-retries` R7) without
  re-authorizing; later parts keep the renewed URL (blazer `uploadPartWithReupload`). — Verify:
  `compose_reads_only_declared_source_length`, `compose_renews_failed_part_url_and_reuses_it`, `compose_cancels_started_file_if_source_is_short`, and `upload_part_inconsistent_response_cancels`.
- **R7.** `b2_finish_large_file` MUST receive `fileId` and `partSha1Array` in part order, using the SHA-1
  reported by each copy or upload response. On a timeout followed by 400, `foundation/errors-retries` R9
  reconciles through `b2_get_file_info`. Compose always starts a new ID. A lookup confirms success
  for the requested finalized ID and assembled length if the expected digest matches either a
  service-verified `contentSha1` or, when `contentSha1` is `none`, the stored `large_file_sha1`.
  A 404 or inconclusive lookup preserves the original timeout. Other lookup errors propagate.
  — Verify: `compose_calls_in_expected_order_and_finishes_with_ordered_hashes`,
  `documented_compose_wire_fixtures_decode_and_send_ordered_hashes`, and the `finish_timeout_*` tests.
- **R8.** There MUST be no SSE-C parameter on `compose`; the API surface MUST NOT accept one. — Verify:
  the `ComposeOptions` compile-fail doc test.
- **R9.** After the large file has started, on error or caller cancellation the SDK MUST call
  `b2_cancel_large_file` when finish has not begun or its first attempt definitely failed.
  It MUST NOT cancel or attach an unfinished-file ID when finish may have committed, including
  on an unresolved timeout or HTTP 500, 502, or 504 from the first finish attempt.
  When cancellation is required, send `{ "fileId": ... }` on a fresh bounded context (30 seconds, independent of the
  caller's cancellation), and when cleanup also fails MUST return both errors (blazer `Compose` deferred
  cancel). On drop or panic before finish, a drop guard MUST attempt to spawn cleanup on the captured runtime; shutdown can prevent it from running. Those paths cannot return a cleanup error. Document the limitation and test runtime shutdown as well as ordinary drop (recommendation; blazer is Go and cancels in a defer). — Verify: `compose_cancels_started_file_if_source_is_short`,
  `compose_cancels_after_caller_cancel`, `compose_reports_cleanup_failure_without_masking_original`, `compose_cancels_on_drop`, `compose_drop_during_explicit_cleanup_retries_best_effort`, `compose_bounds_stalled_cleanup`, `compose_cancels_on_panic`, and `compose_drop_during_runtime_shutdown`.
- **R10.** Parts MUST be processed sequentially in input order in v1 (blazer `Compose` loop); there is no
  concurrency option. Finish MUST still order SHA-1s by part number. — Verify:
  `compose_parts_processed_sequentially` asserting one in-flight part at a time.

## Design

A `ComposePart` enum has `Copy { source: FileId, range: Option<CopyRange> }` and `Upload { reader, len }`.
`validate_layout` is a pure function (count, per-part rules, checked total) tested without I/O. Execution is a
sequential loop that reuses the copy primitive of `files-server-side-copy`, the upload-part URL renewal and
finish reconciliation of `foundation/errors-retries`, and the part-upload path of `large-multipart`. Cleanup
runs from a drop-safe guard that spawns the cancel on a fresh `tokio` timeout scope.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Part count and size limits | R1, R2, R3 |
| Overlapping copies allowed | R5 |
| No SSE-C | R8 |
| Cancel on failure, fresh context | R9 |
| Offline testable | all Verify items via the mock transport |

## Open questions from the intent

All resolved (see the intent for sources):

- Unknown-size final copy: allowed for the final part only, validated by B2. (R2)
- Part concurrency: none in v1, sequential. (R10)
- Uploaded-part buffering: spooled to a temporary file. (R6)
- Cleanup on panic or drop: drop guard with a fresh 30-second cancel. (R9)

## Areas of concern

1. Orphaned unfinished large files accrue storage cost; the cancel path must run on cancellation and panic.
   Owner: Applied AI. Covered by R9.
2. The copy primitive and upload-part path must keep their interfaces stable. Owner: Applied AI. Covered by R5 and R6 (the shared primitives are specified there).
