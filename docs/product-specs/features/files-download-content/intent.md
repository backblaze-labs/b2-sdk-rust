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
wrong range. The Go SDK solves this with `Object.NewReader` and `NewRangeReader` (blazer); the Rust SDK needs
the same behavior as an async stream.

## Proposed outcome
`client.files().download_content(bucket, name)` returns a handle exposing response metadata and an
`AsyncRead`/byte stream of the stored bytes. A range builder selects `offset` and `length` (0 = empty,
negative = remainder). Ranged responses are validated strictly. A completed full download is verified against
the file's SHA-1 when one is available; a mismatch is a typed error.

## Affected users and APIs
- Every SDK user who reads objects.
- `b2_download_file_by_name` (`GET {downloadUrl}/file/<bucket>/<name>`), including the `Range` request header.
- Downstream: `large-parallel-download` and `client-progress` build on this stream.

## Constraints
- Streaming: memory bounded by chunk size, never the object size.
- Returns stored bytes: no transparent gzip decoding.
- The file name is percent-encoded per path segment; non-ASCII and spaces must round-trip.
- Endpoint host validation and token handling come from `foundation/transport-auth`.
- Retries (20 tries for downloads) and error classification come from `foundation/errors-retries`.
- Unit-testable offline through the transport seam.

## Open questions
- Whether a partial range read that is retried mid-stream resumes at the byte offset reached. Recommended: yes,
  re-issue a ranged request from the next unread byte. Resolved in the spec.
