---
type: Intent
title: "Resume an unfinished large-file upload"
description: "Use b2_list_parts to reuse completed compatible parts of an unfinished large file and upload only the missing ones."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Resume an unfinished large-file upload
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
A multi-gigabyte upload that fails at 90 percent should not restart from zero. B2 keeps the uploaded parts
of an unfinished large file, but only for the caller who finds the right unfinished upload and proves the
parts match the source. A naive resume that trusts parts blindly can finish a corrupt file, and for SSE-C
B2 cannot validate a key against parts the SDK skips. The Go SDK offers `Writer.Resume`; the Rust SDK needs
an equivalent with the same contract.

## Proposed outcome
A `resume` option on the large-file upload. When set, the SDK looks for an unfinished large file with the
same name, lists its parts with `b2_list_parts`, reuses the parts whose number, size and SHA-1 match the
current layout and source, uploads only the missing parts (a mismatching listed part fails the resume), and finishes. Resumed progress
credits the previously completed parts.

## Affected users and APIs
- Users uploading large files over unreliable links or in resumable jobs.
- `b2_list_parts`, plus `b2_list_unfinished_large_files` to locate the upload, then `b2_upload_part` and
  `b2_finish_large_file`.
- Builds on `large.multipart`; interacts with `enc.sse_c` (stable key ID) and the lock options.

## Constraints
- Same input, same part layout (part size) and same settings as the original upload.
- SSE-C resume needs the original key and the same stable, non-empty caller key ID; never the secret or a
  key-derived fingerprint as the ID.
- Applies to the large-file path only, not single-request uploads.
- Not a changed-source reconciler: a source that changed since the original upload is not supported; a listed part
  whose SHA-1 differs from the source fails the resume (blazer `b2/writer.go:243-247`).
- Explicit retention and legal-hold options must match the unfinished upload; omitted lock options
  preserve its settings. Encryption mode and algorithm must match.

## Decisions on open questions
- Several unfinished uploads with the same name: decided, refuse. The SDK fails with `InvalidConfig` naming the
  file IDs and asks the caller to cancel the extras; it picks none and cancels none. Corrected from the earlier
  "newest compatible" draft to match blazer (`b2/writer.go:466-475`, doc at `:49-50`). Requirement: spec R3.
- A listed part whose SHA-1 or length differs from the source: decided, fail, do not re-upload. The error is
  `ChecksumMismatch` (non-retryable, `foundation/errors-retries` R1, R3). Corrected from the earlier "re-upload"
  draft to match blazer ("resumable upload was requested, but chunks don't match", `b2/writer.go:243-247`).
  Requirement: spec R5.
