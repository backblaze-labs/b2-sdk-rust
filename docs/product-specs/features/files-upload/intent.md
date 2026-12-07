---
type: Intent
title: "Single-request file upload"
description: "Upload a file in one request with b2_get_upload_url and b2_upload_file, SHA-1 verified, with no chunked encoding."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Single-request file upload
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Most uploads are small enough for one request, but `b2_upload_file` has strict wire rules: an exact
`Content-Length` (chunked transfer encoding is rejected), a SHA-1 of the body, a percent-encoded file name
and info headers, and a per-call upload URL and token that must be replaced on failure. Callers who get any
of these wrong see silent name corruption or opaque 400s. The Go SDK hides this behind `Object.NewWriter`
(files no larger than the effective `ChunkSize` use a single upload); the Rust SDK needs the equivalent.

## Proposed outcome
An async `files().upload(...)` that takes a bucket, a file name, a body source, and optional attributes
(content type, file info). It uploads in one request when the size is at or below the single-upload
threshold, verifies integrity with SHA-1, renews the upload URL on retryable failures, and hands off to
`large.multipart` when the size is above the threshold. It returns the created file version.

## Affected users and APIs
- Every user who stores a file; the first transfer in the quick start.
- `b2_get_upload_url`, `b2_upload_file`.
- Depends on `foundation/core-types` (percent-encoding codec), `foundation/errors-retries` (upload-URL
  renewal) and `foundation/transport-auth`.

## Constraints
- Single request body at most 5 GB; the SDK threshold defaults to the recommended part size from authorize
  (100 MB if unknown) and is never above 5 GB.
- Exact `Content-Length`; never chunked encoding. A known-length source read in one pass may use
  `hex_digits_at_end` (blazer `b2/buffer.go` `nonBuffer`); an unknown-length source cannot be sent here and
  is handled by `large-unbound-incremental`, which buffers it.
- File name UTF-8, at most 1,024 bytes, percent-encoded; name plus all file info at most 7,000 bytes
  (2,048 with SSE-C or Object Lock); at most 10 file info entries (blazer `b2/b2.go:704`, `b2/writer.go:552`).
- An upload failure never calls `b2_authorize_account`; it fetches a new upload URL.
- Retry only when the body is replayable.
- Defaults follow the Core SDKs page §9 (20 tries for uploads, 5 upload-URL attempts, no whole-call timeout).

## Decisions on open questions
- Body type: decided, an `UploadBody` trait with `replayable()`, implemented for `Bytes` and `File`. Blazer
  takes any `io.Reader` and probes seekability at runtime (`b2/writer.go` `ReadFrom`), so the trait is a Rust
  recommendation for the Rust API (replayability checks are offline). Requirement: spec R7, Design.
- Buffering a non-replayable stream: decided, `files-upload` never buffers; a non-replayable known-length body
  gets one attempt and a non-retryable error. Unknown-length streams are buffered in `large-unbound-incremental`,
  matching blazer's memory buffer (`b2/writer.go` `init`, `newBuffer`). Requirement: spec R7.
