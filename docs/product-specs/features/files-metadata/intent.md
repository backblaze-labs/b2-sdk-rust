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
body to learn it. B2 exposes this as `b2_get_file_info` (by file ID); by name, blazer uses a one-result `b2_list_file_names`
probe. Neither blazer call sends SSE-C headers, and the response carries only the key's MD5, never the key. The Go SDK offers `Bucket.GetFileInfoByName` and
`Object.Attrs`; the Rust SDK needs a single, typed metadata read.

## Proposed outcome
`files().info_by_id(file_id)` and `files().info_by_name(bucket, name)` return a typed `FileInfo` with size,
content type, SHA-1 (or its absence), custom file info, upload timestamp and state. No SSE-C key is taken or
sent; encryption metadata (mode, algorithm, key MD5) is returned.

## Affected users and APIs
- Callers that gate behavior on metadata: upload-skip checks, ranged-download sizing, finish-reconciliation.
- `b2_get_file_info` under `/b2api/v4/`.
- Inside the SDK: `large-parallel-download` (length first) and the finish-reconciliation rule in
  `foundation/errors-retries`.

## Constraints
- No file body is transferred.
- A large file's `contentSha1` is `none`; its only whole-file checksum is `large_file_sha1` in file info.
- No SSE-C key is sent; if a server response ever echoes a customer key it is dropped, never stored or logged
  (blazer `fileEncryptionMetadata`).
- Unit-testable offline.

## Open questions
- How by-name lookup is realized on the wire. Resolved in the spec: one-result `b2_list_file_names`
  (`startFileName = prefix = name`, `maxFileCount = 1`), exact-name match, metadata read from that entry
  (blazer `base.GetFileInfoByName`); no follow-up get-by-ID.
- Whether state is an extensible enum. Resolved in the spec: yes, with a catch-all.
