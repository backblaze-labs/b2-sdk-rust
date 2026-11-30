---
type: Intent
title: "Reading file metadata without downloading"
description: "Fetch size, content type, checksum, custom info and state for a file by name or by ID, without downloading its body."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Reading file metadata without downloading
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Callers often need a file's size, content type, checksum, custom info or state before deciding what to do
(skip an upload, size a ranged download, check whether a large upload finished) and should not pull the
body to learn it. B2 exposes this as `b2_get_file_info` (by file ID) and as a by-name lookup; for an
SSE-C file the metadata read needs the customer key. The Go SDK offers `Bucket.GetFileInfoByName` and
`Object.Attrs`; the Rust SDK needs a single, typed metadata read.

## Proposed outcome
`files().info_by_id(file_id, options)` and `files().info_by_name(bucket, name, options)` return a typed
`FileInfo` with size, content type, SHA-1 (or its absence), custom file info, upload timestamp and state.
For an SSE-C file the caller passes the key through options.

## Affected users and APIs
- Callers that gate behavior on metadata: upload-skip checks, ranged-download sizing, finish-reconciliation.
- `b2_get_file_info` under `/b2api/v4/`.
- Inside the SDK: `large-parallel-download` (length first) and the finish-reconciliation rule in
  `foundation/errors-retries`.

## Constraints
- No file body is transferred.
- A large file's `contentSha1` is `none`; its only whole-file checksum is `large_file_sha1` in file info.
- SSE-C metadata reads need the key, and the key is never logged.
- Unit-testable offline.

## Open questions
- How by-name lookup is realized on the wire (a single-name `b2_list_file_names` prefix probe versus a
  dedicated call). Resolved in the spec.
- Whether state is an extensible enum. Resolved in the spec.
