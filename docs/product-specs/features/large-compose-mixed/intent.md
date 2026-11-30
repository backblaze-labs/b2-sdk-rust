---
type: Intent
title: "Compose a large file from uploaded and copied parts"
description: "Assemble a large file from an ordered list of server-side-copied ranges and newly uploaded parts. Deferred build, full spec written."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Compose a large file from uploaded and copied parts
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

Build status: deferred. The spec is complete so the work can be scheduled without redesign.

## Problem
Callers sometimes need a new large object made from existing objects plus a little fresh data (concatenate,
splice a header or tail, take a slice) without downloading and re-uploading the bytes. B2 supports this
through a large file whose parts are filled by `b2_copy_part` and `b2_upload_part`. Getting the part limits,
ordering, and cleanup wrong leaves orphaned unfinished large files. Blazer provides `Bucket.Compose` with
`PartFromCopy` and `PartFromReader`.

## Proposed outcome
`client.large().compose(bucket, name, parts, opts)` takes an ordered list of `ComposePart` values (copy from a
source file ID and optional range, or upload from a reader of known size), validates the layout locally where
sizes are known, starts a large file, fills each part, finishes it, and cancels the unfinished output on any
failure.

## Affected users and APIs
- Users assembling objects from existing data.
- `b2_start_large_file`, `b2_copy_part`, `b2_upload_part` (with `b2_get_upload_part_url`),
  `b2_finish_large_file`, `b2_cancel_large_file`.
- Shares part machinery with `large-multipart`; copy primitives with `files-server-side-copy`.

## Constraints
- 2 to 10,000 parts; every non-final part at least 5,000,000 bytes; each part at most 5,000,000,000 bytes;
  known total at most 10,000,000,000,000 bytes (10 TB).
- Copied ranges may overlap.
- No SSE-C option on compose.
- On failure the unfinished output is cancelled on a fresh bounded context, including after caller
  cancellation, and a cleanup failure is also reported.
- Offline testable through the transport seam.

## Open questions
- Whether a final whole-file copy of unknown size is allowed. Recommended: yes, with limits validated by B2
  after start, as in Blazer. Resolved in the spec.
