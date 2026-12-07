---
type: Intent
title: "Download file content by name"
description: "Stream the visible version of a file by name, with byte ranges, strict range validation and full-download SHA-1 verification."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Download file content by name
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Callers need to read a stored object by bucket and name, whole or in part, without buffering it in memory and
without silently accepting corrupt or truncated bytes. B2 returns different shapes for full and ranged
requests (200 versus 206), reports no whole-file SHA-1 for large files, and a misbehaving proxy can return the
wrong range. The Go SDK solves this with `Object.NewReader` and `NewRangeReader` (blazer `b2/b2.go`,
`b2/reader.go`) and validates ranged replies in `base/base.go` (`validateRangeResponse`,
`ErrInvalidRangeResponse`); the Rust SDK needs the same behavior as an async stream.

## Proposed outcome
`client.files().download_content(bucket, name)` returns a handle exposing response metadata and an
`AsyncRead`/byte stream of the stored bytes. A range builder selects `offset` and `length` (0 = empty,
negative = remainder). Ranged responses are validated strictly. A completed full download is verified against
the file's SHA-1 when one is available (the `large_file_sha1` info value stands in when `contentSha1` is
`none`); a mismatch is a typed error.

## Affected users and APIs
- Every SDK user who reads objects.
- `b2_download_file_by_name` (`GET {downloadUrl}/file/<bucket>/<name>`), including the `Range` request header.
- Downstream: `large-parallel-download` and `client-progress` build on this stream.

## Constraints
- Streaming: memory bounded by chunk size, never the object size.
- Returns stored bytes: no transparent decoding; the request sends `Accept-Encoding: identity` (blazer
  `base/base.go` `downloadFile`).
- The file name is percent-encoded per path segment (space as `%20`); non-ASCII and spaces must round-trip.
- Endpoint host validation and token handling come from `foundation/transport-auth`; the session token is sent
  raw in `Authorization`.
- Retries (20 tries for downloads) and error classification come from `foundation/errors-retries`.
- Unit-testable offline through the transport seam.

## Open questions
All resolved; the decision, requirement and source of each:

- **Does a retried mid-stream failure resume at the byte reached?** Decision: yes. The SDK re-issues a ranged
  request from the next unread byte, addressed by the file ID taken from the first response's `X-Bz-File-Id`
  (never by name again), and the resumed reply passes the same strict range validation. Requirement: spec R8.
  Source: blazer pins the version after the first response (`b2/reader.go` `downloadChunk`, `b2/b2.go`
  `NewRangeReader` doc: "Fresh handles resolve the name once, then use the ID for subsequent chunks and
  retries"). Blazer restarts a whole buffered chunk on a short read (`b2/reader.go` `thread`, up to
  `maxShortReadAttempts`); resuming mid-stream is a recommendation for a streaming reader (unverified live).
- **Does reading past the end of the object fail?** Decision: no. A 416 on the first request yields an empty
  stream. Requirement: spec R4a. Source: `b2/baseline.go` `downloadFileByName` maps 416 to `errNoMoreContent`,
  which `b2/reader.go` `thread` treats as end of content.
- **Which error names does a bad range reply and a checksum mismatch use?** Decision: `ErrorKind::ChecksumMismatch`
  and, for a bad range reply, `ErrorKind::StreamIo` carrying the public source type `InvalidRangeResponse`
  (`foundation/errors-retries` R1 has no dedicated variant; it is not retryable). Requirement: spec R4, R5.
  Source: blazer `base.ErrInvalidRangeResponse` is a sentinel wrapped with context.
