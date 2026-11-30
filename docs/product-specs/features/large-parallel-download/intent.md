---
type: Intent
title: "Parallel ranged download of a large file"
description: "Bounded-concurrency ranged download of a large file, pinned to one file ID so concurrent chunks read a single version."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Parallel ranged download of a large file
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
A single sequential stream underuses bandwidth on a large object. Splitting into concurrent ranged requests
speeds it up but is unsafe by name: if the visible version changes between chunks the output mixes two
versions (a torn read). Chunks must also be written in order, with bounded memory. Blazer offers
`ConcurrentDownloads` and `ChunkSize` on its reader; the Rust SDK needs a safe equivalent.

## Proposed outcome
`client.files().parallel_download(target, opts)` resolves the object to one file ID and its length with a
single `b2_get_file_info`, then fetches fixed-size ranges by ID with a bounded number of concurrent requests,
and delivers them to the caller in order as a stream or into a seekable writer.

## Affected users and APIs
- Users downloading large objects.
- `b2_get_file_info` (length and ID resolution) and `b2_download_file_by_id` with `Range`.
- Builds on `files-download-by-id`; reports through `client-progress`.

## Constraints
- Every chunk is requested by file ID, never by name.
- Concurrency default 4, bounded 1..=32; peak memory is concurrency x chunk size.
- Chunk size default from the recommended part size; minimum 1 byte of range is invalid to request when the
  object is empty.
- Strict 206 range validation applies to every chunk.
- Cancellation by dropping the stream or the caller deadline stops all in-flight chunks.
- Offline testable through the transport seam.

## Open questions
- Whether to offer an unordered output mode. Recommended: no, ordered only in v1. Resolved in the spec.
