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
`Bucket.DownloadFileByID(ctx, fileID, keys...)` (blazer `b2/b2.go`); the Rust SDK needs the equivalent.

## Proposed outcome
`client.files().download_by_id(file_id, opts)` returns the same stream-and-metadata handle as
`files-download-content`, bound to one immutable version, with an optional SSE-C key option.

## Affected users and APIs
- SDK users who need version-exact reads.
- `b2_download_file_by_id` (`GET {downloadUrl}/b2api/v4/b2_download_file_by_id?fileId=...`; blazer
  `base/base.go` `DownloadFileByIDWithSSEC`, `internal/b2types/b2types.go` `V4api`).
- `large-parallel-download` depends on this for torn-read safety.

## Constraints
- Reuses the stream, metadata, SHA-1 and range-validation behavior of `files-download-content`; no second
  implementation.
- The SSE-C key (and its MD5), and the file ID, are never logged, `Debug`-printed or placed in errors (blazer
  `base/base.go` `redactDownloadIDText`, `logRequest`).
- A version with SSE-C and no key must fail with a clear error before bytes are exposed.
- Offline testable through the transport seam.

## Open questions
All resolved:

- **Does the by-ID handle expose progress and chunk-size knobs?** Decision: it exposes the same range option as
  by-name and the SSE-C option; progress is reported through `client-progress` like any download; chunk-size and
  concurrency knobs exist only on `large-parallel-download`. Requirement: spec R3. Source: blazer's public
  `Bucket.DownloadFileByID` makes one request with no range, verify or progress knobs (`b2/b2.go`), while its
  chunked reader uses the same by-ID primitive with ranges (`b2/reader.go` `downloadChunk`); the Rust handle is
  one shared type, so range is available and the rest is not duplicated.
- **What does a missing SSE-C key look like?** Decision: the server error is surfaced as `ErrorKind::Api`
  (server status and `b2_code` preserved, including documented 403 for a wrong key), with a fixed hint appended when no key was supplied. Requirement: spec R6.
  Source: recommendation for the failure shape (unverified live).
- **What happens when the pinned version is deleted?** Decision: `ErrorKind::Api` with `status() == 404`.
  Requirement: spec R8. Source: blazer `b2/b2.go` `NewReader` doc ("A deleted pinned version returns a not-found
  error").
