---
type: Spec
title: "Resume an unfinished large-file upload"
description: "Numbered requirements and design for reusing completed compatible parts via b2_list_parts and uploading only missing parts."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/large-resume/intent.md
---

# Spec: Resume an unfinished large-file upload
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `large.resume`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: seeded part length and digest, rejection of a changed source, then
completion using the original source.
[Demo evidence](../../live-verification.md#multipart-and-parallel-transfers).

## What it does
With `resume` enabled, finds an unfinished large file of the same name in the bucket, lists its parts with
`b2_list_parts`, compares each listed part's number, length and SHA-1 with the current source and layout,
reuses the matching parts, uploads only the missing ones (a mismatching listed part fails the resume), and finishes the existing large
file. Reused parts are credited to progress.

## What it does not do
Not a changed-source reconciler: it does not detect or repair a source that changed since the original
upload. No resume for single-request uploads; no cross-process job registry (the caller retains the input
and settings); no automatic cancel of other unfinished uploads; no resume of sync runs
(`client-sync`); no choice of a different part size mid-way.

## Limits & caveats
When an unfinished upload is found, use a known-length replayable input with the original part layout (same part size); the SDK reads it once to preverify existing parts and reopens it for upload. An unknown-length or non-replayable input cannot safely preverify every reused part and fails without uploading or cancelling that unfinished file. If no unfinished file exists, normal upload behavior applies, including the single-pass checksum contract in decisions.md §D7. Unknown-length input at or below the threshold uses the normal single-request path and ignores resume. SSE-C resume requires the
original key material and the same stable, non-empty caller key ID, because B2 cannot validate a key
against parts the SDK skips; the ID must not be the secret or a key-derived fingerprint and must not be
reused for a different key. Explicit retention and legal-hold options must match the unfinished upload;
omitted lock options preserve its settings. Encryption mode and algorithm must match. The local simulator models unfinished uploads and part listings, and the demo exercises resume against it;
synthetic v4 fixtures based on the API documentation provide additional wire-shape coverage; they are not recorded B2 responses. Live B2 has not been exercised in this run. The simulator only issues cursors corresponding to started uploads and rejects IDs it never issued; B2 documents that its own continuation cursor may not identify an actual upload, so this simulator rule is not a claim about live B2.

Sources: Go SDK usage guide "Resume a failed multipart upload" (`Writer.Resume`), SSE-C and lock
sections, wire rules for large files, Gemini §3.7 (resumability). Where the research and the Core SDKs
page disagree, the Core SDKs page wins.

Verified against blazer: resume lists unfinished files with a name prefix and keeps the exact-name matches
(`b2/writer.go:458-466`; request `namePrefix`, `bucketId`, `startFileId`, `maxFileCount`, response `files`,
`nextFileId`, `internal/b2types/b2types.go:466-476`); none found starts a new large file (`b2/writer.go:477-479`);
more than one is an error and nothing is cancelled (`:466-475`); lock mismatch and encryption mode, algorithm and
SSE-C key ID are checked before any part (`:480-485`, `:558-625`). The Rust SDK reads content type, file info,
retention, legal hold, SSE-C key ID and encryption from the matching unfinished-file listing entry; parts are listed with
`startPartNumber`, `maxPartCount` (blazer asks 100) and `nextPartNumber` until empty or 0 (`b2/writer.go:488-505`,
`b2types.go:340-352`); a listed part is skipped only if its SHA-1 equals the local chunk's, otherwise the upload fails
(`b2/writer.go:243-251`); listed parts beyond the source's part count fail (`b2/writer.go:872-878`); omitted lock
options preserve the file's settings (`b2/writer.go:58-60`). Corrected from the earlier draft: several unfinished
uploads fail rather than picking the newest, and a mismatching part fails rather than being re-uploaded. Blazer
silent, kept as recommendations: list page size 1,000 (the B2 maximum; any page size is conformant), comparing
the listed length as well as the SHA-1, and detecting mismatches before the first upload.

## Requirements

- **R1.** The upload options MUST expose `resume` (default off); when off, behavior MUST be exactly
  `large.multipart`. — Verify: `resume_off_starts_new_large_file` asserts `b2_start_large_file` is
  called and `b2_list_parts` is not.
- **R2.** When on, the SDK MUST locate an unfinished large file with the same bucket and name via
  `b2_list_unfinished_large_files`, and if none exists MUST start a new large file. — Verify:
  `resume_without_unfinished_starts_new` on the mock transport. If a fresh upload uses a
  non-replayable source and fails, the SDK MUST attempt cancellation; if cancellation fails or
  times out, the returned error MUST identify the unfinished file so the caller can cancel it.
  On drop, cancellation remains best effort. — Verify: `fresh_single_pass_resume_failure_cancels_and_can_be_retried` and
  `fresh_single_pass_resume_cancel_failure_reports_orphan_id`, `fresh_single_pass_resume_drop_cancels`,
  `fresh_unknown_single_pass_resume_failure_cancels`, and
  `fresh_unknown_single_pass_resume_cancel_failure_reports_orphan_id`, `fresh_unknown_single_pass_resume_drop_cancels`, and
  `fresh_single_pass_retry_and_cancel_failure_keeps_orphan_id_on_outer_error`,
  `fresh_known_single_pass_cancel_timeout_reports_orphan_id`, and
  `fresh_unknown_single_pass_cancel_timeout_reports_orphan_id`.
- **R3.** If more than one unfinished upload has the exact same name in the bucket, the SDK MUST fail with
  `InvalidConfig` naming the file IDs, MUST NOT choose one and MUST NOT cancel any. — Verify:
  `resume_multiple_unfinished_same_name_fails_cancels_none`.
- **R4.** The SDK MUST list all parts with `b2_list_parts`, following `nextPartNumber` until null, and
  MUST reuse a part only if its part number, `contentLength` and `contentSha1` equal those computed from
  the current source and part size. — Verify: `resume_paginates_list_parts` (more than 1,000 parts) and
  `resume_uploads_only_missing_and_finishes_ordered` and `resume_mismatched_part_fails_checksum_mismatch`.
- **R5.** A listed part whose length or SHA-1 differs from the source MUST fail the resume with
  `ChecksumMismatch` and MUST NOT be re-uploaded; a listed part with a number beyond the current layout MUST
  fail with `InvalidConfig`. Both MUST be detected before any part is uploaded (blazer detects them during upload;
  recommendation). Nothing is cancelled, so the caller can retry with the right source. — Verify:
  `resume_mismatched_part_fails_checksum_mismatch` and `resume_extra_part_fails_invalid_config`, each asserting zero
  `b2_upload_part` calls.
- **R6.** Only missing parts MUST be uploaded, through the concurrency rules of
  `large.concurrent_parts`, and `b2_finish_large_file` MUST receive the full ordered `partSha1Array`
  covering reused and new parts. — Verify: `resume_uploads_only_missing_and_finishes_ordered` asserting
  upload calls equal the missing count.
- **R7.** Retention, legal-hold and encryption settings supplied explicitly MUST equal those in the
  matching unfinished-upload listing entry; a mismatch MUST fail with `InvalidConfig` before any part is uploaded, and omitted lock
  options MUST preserve the unfinished file's settings. — Verify: `resume_rejects_legal_hold_mismatch`, `resume_rejects_retention_mismatch`,
  `resume_rejects_encryption_mode_mismatch`, `resume_rejects_same_mode_different_retention_timestamp`,
  `resume_rejects_unreadable_retention` and `resume_omitted_locks_preserved`.
- **R8.** SSE-C resume MUST require a non-empty caller key ID; without one the SDK MUST fail with
  `InvalidConfig` rather than skip parts unchecked, and the key ID MUST NOT be derived from the key. —
  Verify: `resume_sse_c_requires_key_id` and a canary test that the key and its derived hashes never
  appear in logs or errors.
- **R9.** Progress MUST credit reused parts at the start of the resumed upload. — Verify:
  `resume_progress_credits_reused_parts` (requires the `client-progress` hook; skipped if absent).
- **R10.** Resume MUST NOT be applied to single-request uploads; a source at or below the threshold with
  `resume` set MUST upload normally and ignore the flag. — Verify: `resume_ignored_for_small_files`.

## Design

`resume` is a step before part scheduling in the `LargeUpload` job. `find_unfinished` calls
`b2_list_unfinished_large_files` (paginated by `startFileId`), requests `namePrefix = name` and keeps exact-name
matches; more than one fails (R3). The SDK verifies content type, encryption, file info, retention, and
legal hold from the matching listing entry. B2 rejects `b2_get_file_info` on unfinished IDs.
`existing_parts` pages `b2_list_parts` (`startPartNumber`, `maxPartCount` 1,000) into a `BTreeMap<u32, PartInfo>`. The planner
hashes each source slice, consults the map (a mismatch fails per R5) and produces a `to_upload` set; the concurrent engine uploads
only that set, and the finish array merges reused and new digests. The SSE-C key ID is carried in the
upload options; the SDK compares it with the ID stored in file info when the original upload started
(under the reserved info key `sse_c_key_id`, never the secret; blazer `b2/writer.go:ssecKeyIDFileInfo`). Code lives with the existing multipart implementation in `src/files/large_upload.rs`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Same input, layout and settings | R4, R5, R7 |
| SSE-C stable key ID | R8 |
| Large-file path only | R1, R10 |
| Not a changed-source reconciler | R4, R5 (mismatch and extra parts fail) and the documented caveat |
| Lock and encryption settings match | R7 |

## Open questions from the intent

- Several unfinished uploads with the same name: resolved, fail with `InvalidConfig` listing the IDs, cancel
  none (R3). Source: blazer `b2/writer.go:466-475`.
- Local SHA-1 mismatch of a listed part: resolved, fail with `ChecksumMismatch`, no re-upload (R5). Source:
  blazer `b2/writer.go:243-247`.

## Areas of concern

1. Reusing a part B2 accepted but whose content differs from the current source would finish a corrupt
   file. Owner: Applied AI. Covered by R4's SHA-1 comparison and R5 (mismatch fails); a changed source remains out of scope
   and is documented.
2. SSE-C parts skipped under a wrong key cannot be detected by B2. Owner: Applied AI / security reviewer.
   Covered by R8.
3. Resuming the wrong unfinished upload when names repeat. Owner: Applied AI. Covered by R3 (fail, never choose).
