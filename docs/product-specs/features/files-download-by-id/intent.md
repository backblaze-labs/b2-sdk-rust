---
type: Intent
title: "Download a file version by file ID"
description: "Stream an exact immutable file version by its file ID, with an SSE-C key when the version requires one."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Download a file version by file ID
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
A name resolves to whichever version is currently visible, so two reads of the same name can return different
bytes. Callers that need a specific version (an audit, a rollback, a multi-request ranged read) need to select
it by file ID. A version stored with SSE-C also cannot be read without the customer key. The Go SDK exposes
`Bucket.DownloadFileByID(ctx, fileID, keys...)`; the Rust SDK needs the equivalent.

## Proposed outcome
`client.files().download_by_id(file_id, opts)` returns the same stream-and-metadata handle as
`files-download-content`, bound to one immutable version, with an optional SSE-C key option.

## Affected users and APIs
- SDK users who need version-exact reads.
- `b2_download_file_by_id` (`GET {downloadUrl}/b2api/v4/b2_download_file_by_id?fileId=...`).
- `large-parallel-download` depends on this for torn-read safety.

## Constraints
- Reuses the stream, metadata, SHA-1 and range-validation behavior of `files-download-content`; no second
  implementation.
- The SSE-C key is never logged, `Debug`-printed or placed in errors.
- A version with SSE-C and no key must fail with a clear error before bytes are exposed.
- Offline testable through the transport seam.

## Open questions
- Whether the by-ID handle exposes progress and chunk-size knobs as the Go `*Reader` does not. Recommended:
  expose the same range option as by-name, since the Rust handle is one type. Resolved in the spec.
