---
type: Intent
title: "Unknown-length stream upload"
description: "Upload a stream of unknown length by slabbing it into part-sized buffers, using a single upload when it ends under one part."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Unknown-length stream upload
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Pipes, network streams and generated data have no length up front, but B2 uploads need an exact
`Content-Length` and, for a large file, a start call before the first part. The SDK must therefore buffer
the stream into fixed-size slabs, decide between a single upload and the large-file protocol only after
reading, and compute checksums incrementally. The Go SDK does this in `Writer.Write` and `ReadFrom`
(`Object.NewWriter`), with buffers held in memory or in temporary files.

## Proposed outcome
An async upload that accepts an `AsyncRead` or byte `Stream` of unknown length. It fills a part-sized
buffer; if the stream ends during the first read with fewer bytes than one part, it performs a single
`b2_upload_file`; otherwise it starts a large file and uploads each full slab as a part, then finishes
with the ordered part SHA-1s. Peak memory is bounded by the part size and the concurrency setting.

## Affected users and APIs
- Users uploading from pipes, sockets, compression or encryption streams, and generated data.
- `b2_upload_file` (short stream) or `b2_start_large_file`, `b2_upload_part`, `b2_finish_large_file`.
- Builds on `files.upload`, `large.multipart` and `large.concurrent_parts`.

## Constraints
- Total size unknown up front: the whole-file SHA-1 is unknown at start, so per-part SHA-1s are the
  integrity check.
- Exact `Content-Length` for every request: slabs are fully buffered, never streamed with chunked encoding.
- EOF on the first read with fewer bytes than the part size means a single upload.
- Exactly one part-size of bytes (EOF at the boundary) is a single upload, not a one-part large file.
- Same limits as `large.multipart`: at most 10,000 parts, non-final parts at least 5 MB.
- Memory is part size times in-flight slabs; an optional file-backed buffer trades RAM for disk.

## Open questions
- Whether `large_file_sha1` can be written when the length is unknown. B2 takes file info at start, before
  the digest is known. Recommended: omit `large_file_sha1` in this mode and say so; per-part SHA-1s are
  verified by B2. Resolved in the spec.
- Whether to ship the file-backed slab buffer in the first version. Recommended: in-memory only, with the
  disk option as a later option. Resolved in the spec.
