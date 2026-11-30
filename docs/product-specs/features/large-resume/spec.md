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

## What it does
With `resume` enabled, finds an unfinished large file of the same name in the bucket, lists its parts with
`b2_list_parts`, compares each listed part's number, length and SHA-1 with the current source and layout,
reuses the matching parts, uploads only the missing or mismatching ones, and finishes the existing large
file. Reused parts are credited to progress.

## What it does not do
Not a changed-source reconciler: it does not detect or repair a source that changed since the original
upload. No resume for single-request uploads; no cross-process job registry (the caller retains the input
and settings); no automatic cancel of other unfinished uploads; no resume of sync runs
(`client-sync`); no choice of a different part size mid-way.

## Limits & caveats
Reopen the same input and use the original part layout (same part size). SSE-C resume requires the
original key material and the same stable, non-empty caller key ID, because B2 cannot validate a key
against parts the SDK skips; the ID must not be the secret or a key-derived fingerprint and must not be
reused for a different key. Explicit retention and legal-hold options must match the unfinished upload;
omitted lock options preserve its settings. Encryption mode and algorithm must match. The local
simulator does not support unfinished-upload and part-listing paths, so resume is verified against
recorded v4 fixtures and live B2, not the in-crate simulator.

Sources: Go SDK usage guide "Resume a failed multipart upload" (`Writer.Resume`), SSE-C and lock
sections, wire rules for large files, Gemini §3.7 (resumability). Where the research and the Core SDKs
page disagree, the Core SDKs page wins.

## Requirements

- **R1.** The upload options MUST expose `resume` (default off); when off, behavior MUST be exactly
  `large.multipart`. — Verify: `resume_off_starts_new_large_file` asserts `b2_start_large_file` is
  called and `b2_list_parts` is not.
- **R2.** When on, the SDK MUST locate an unfinished large file with the same bucket and name via
  `b2_list_unfinished_large_files`, and if none exists MUST start a new large file. — Verify:
  `resume_without_unfinished_starts_new` on the mock transport.
- **R3.** If several unfinished uploads match, the SDK MUST select the newest one whose settings are
  compatible and MUST NOT cancel the others. — Verify: `resume_picks_newest_compatible_leaves_others`.
- **R4.** The SDK MUST list all parts with `b2_list_parts`, following `nextPartNumber` until null, and
  MUST reuse a part only if its part number, `contentLength` and `contentSha1` equal those computed from
  the current source and part size. — Verify: `resume_paginates_list_parts` (more than 1,000 parts) and
  `resume_reuses_only_matching_parts`.
- **R5.** A listed part whose length or SHA-1 differs from the source MUST be re-uploaded with the same
  part number; a listed part with a number beyond the current layout MUST cause `ResumeMismatch`. —
  Verify: `resume_mismatched_part_is_reuploaded` and `resume_extra_part_is_mismatch_error`.
- **R6.** Only missing or mismatching parts MUST be uploaded, through the concurrency rules of
  `large.concurrent_parts`, and `b2_finish_large_file` MUST receive the full ordered `partSha1Array`
  covering reused and new parts. — Verify: `resume_uploads_only_missing_and_finishes_ordered` asserting
  upload calls equal the missing count.
- **R7.** Retention, legal-hold and encryption settings supplied explicitly MUST equal those of the
  unfinished file; a mismatch MUST fail with `ResumeMismatch` before any part is uploaded, and omitted lock
  options MUST preserve the unfinished file's settings. — Verify: `resume_rejects_lock_mismatch`,
  `resume_rejects_encryption_mode_mismatch` and `resume_omitted_locks_preserved`.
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
`b2_list_unfinished_large_files` (paginated by `startFileId`), filters by name and bucket and by the
settings of R7 (read from the listing's `fileInfo`, retention, legal hold and encryption fields), and
picks the newest. `existing_parts` pages `b2_list_parts` into a `BTreeMap<u32, PartInfo>`. The planner
hashes each source slice and consults the map to produce a `to_upload` set; the concurrent engine uploads
only that set, and the finish array merges reused and new digests. The SSE-C key ID is carried in the
upload options; the SDK compares it with the ID stored in file info when the original upload started
(written under a reserved info key, never the secret). Code lives in `src/large/resume.rs`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Same input, layout and settings | R4, R5, R7 |
| SSE-C stable key ID | R8 |
| Large-file path only | R1, R10 |
| Not a changed-source reconciler | R4, R5 (mismatch re-uploads; extra parts error) and the documented caveat |
| Lock and encryption settings match | R7 |

## Open questions from the intent

- Several unfinished uploads with the same name: resolved — newest compatible, others untouched. (R3)
- Local SHA-1 mismatch of a listed part: resolved — re-upload that part. (R5)

## Areas of concern

1. Reusing a part B2 accepted but whose content differs from the current source would finish a corrupt
   file. Owner: Applied AI. Covered by R4's SHA-1 comparison and R5; a changed source remains out of scope
   and is documented.
2. SSE-C parts skipped under a wrong key cannot be detected by B2. Owner: Applied AI / security reviewer.
   Covered by R8.
3. Choosing the wrong unfinished upload when names repeat. Owner: Applied AI. Covered by R3.
