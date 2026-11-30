---
type: Intent
title: "Large-file multipart upload"
description: "Upload a large file in parts with b2_start_large_file, b2_upload_part, b2_finish_large_file and b2_cancel_large_file."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Large-file multipart upload
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Files above the single-upload threshold must use the large-file protocol: start, upload numbered parts,
then finish with the ordered list of part SHA-1s. The rules are easy to violate: part count and size
limits, ordering of the checksum array, the whole-file checksum living in file info (B2 returns
`contentSha1: none` for a large file), and cleanup of abandoned uploads. The Go SDK handles this inside
`Writer` when a file is larger than `ChunkSize`; the Rust SDK needs the same, sequentially first.

## Proposed outcome
An async multipart upload that starts a large file, splits the input into parts of a configured size,
uploads each with its own upload URL and SHA-1, finishes with the ordered `partSha1Array`, and records
`large_file_sha1` in file info. A cancel call abandons an unfinished upload so no billable parts remain.
Concurrency is added by `large.concurrent_parts`; this capability defines correctness and the protocol.

## Affected users and APIs
- Users uploading files larger than the threshold, up to 10 TB.
- `b2_start_large_file`, `b2_get_upload_part_url`, `b2_upload_part`, `b2_finish_large_file`,
  `b2_cancel_large_file`.
- Called by `files.upload` above the threshold; extended by `large.concurrent_parts`, `large.resume`,
  `large.unbound_incremental`.

## Constraints
- Large file 5 MB to 10 TB; 2 to 10,000 parts with no gaps; each part 5 MB to 5 GB except the last.
- Part size defaults to the recommended part size from authorize (100 MB if unknown; blazer's fixed default is
  1e8, `b2/writer.go:276`); minimum 5 MB (`absoluteMinimumPartSize`, 5,000,000 bytes on B2).
- `contentSha1` of a large file is `none`; the whole-file SHA-1 is stored as `large_file_sha1` in file info.
- Every part is sent with its SHA-1 and an exact `Content-Length`; no chunked encoding.
- Part failures renew the part upload URL; they never call `b2_authorize_account`.
- A failed or cancelled upload must be cancelled so no orphan parts remain.

## Decisions on open questions
- Whole-file SHA-1 timing: decided, for a seekable source hash once before `b2_start_large_file` and send
  `large_file_sha1` in the start `fileInfo`; unknown-length sources omit it (`large-unbound-incremental`).
  Blazer takes `large_file_sha1` from the caller's `Attrs.SHA1` and writes it into start info
  (`b2/writer.go:906-907`); it never computes it, so the first-pass hash is a Rust recommendation. Requirement: spec R8.
- Finish timeout reconciliation: decided, the rule lives in `foundation/errors-retries` and this spec requires
  the behavior. Blazer is silent on it (no `b2_get_file_info` call in `b2/writer.go` finish path, `:879`); the
  source is the Core SDKs page. Requirement: spec R9.
