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
versions (a torn read). Chunks must also be delivered in order, with bounded memory. Blazer offers
`ConcurrentDownloads` and `ChunkSize` on its reader (`b2/reader.go`) and pins the version after the first
response; the Rust SDK needs a safe equivalent.

## Proposed outcome
`client.files().parallel_download(target, opts)` pins the object to one file ID and its total length, then
fetches fixed-size ranges by ID with a bounded number of concurrent requests, and delivers them to the caller
in order as a byte stream. Pinning is by the first ranged response for a name target (its `X-Bz-File-Id` and
`Content-Range` total, as in blazer `b2/reader.go` `downloadChunk`) and by one `HEAD` of
`b2_download_file_by_id` for a file-ID target (blazer `initFunc`). `b2_get_file_info` is not used: it takes a
file ID only and cannot resolve a name, and blazer never calls it for a download.

## Affected users and APIs
- Users downloading large objects.
- `b2_download_file_by_name` (the first chunk of a name target only) and `b2_download_file_by_id`
  (`GET` with `Range` for every other chunk, `HEAD` for length of an ID target).
- Builds on `files-download-by-id`; reports through `client-progress`.

## Constraints
- Every chunk after the pinning response is requested by file ID, never by name.
- Chunk size defaults to 10,000,000 bytes (blazer `b2/reader.go` `initFunc`); concurrency defaults to 4 and is
  bounded 1..=32 (a recommendation: blazer's zero value is 1 and it has no upper bound); peak memory is
  concurrency x chunk size. A chunk size of 0 is invalid.
- Strict 206 range validation applies to every chunk.
- Cancellation by dropping the stream or the caller deadline stops all in-flight chunks.
- Offline testable through the transport seam.

## Open questions
All resolved:

- **Unordered output mode?** Decision: no; ordered only in v1. Requirement: spec R5. Source: blazer's `Reader`
  is an in-order `io.Reader` (`b2/reader.go` `curChunk`, `Read`).
- **How is length and ID resolved without `b2_get_file_info`?** Decision: first by-name ranged GET pins the ID
  and total for a name target; `HEAD` by ID gives the total for an ID target. Requirement: spec R1. Source:
  blazer `b2/reader.go` `downloadChunk` and `initFunc`.
- **Default chunk size and concurrency?** Decision: 10,000,000 bytes (blazer-verified) and 4 (recommendation,
  Core SDKs §9 pool size; blazer's zero value is 1). Requirement: spec R4, R9.
- **Output into a seekable writer?** Decision: out of scope for v1; callers copy the stream themselves.
  Source: blazer offers no such sink.
