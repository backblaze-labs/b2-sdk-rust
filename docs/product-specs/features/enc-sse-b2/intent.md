---
type: Intent
title: "SSE-B2 server-side encryption"
description: "Backblaze-managed AES256 server-side encryption on upload and as a bucket default."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: SSE-B2 server-side encryption
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Applications want files encrypted at rest with keys Backblaze manages, either per upload or as a bucket
default. The wire form is a header (`X-Bz-Server-Side-Encryption: AES256`) on uploads and a
`defaultServerSideEncryption` object on the bucket. The Go SDK offers `WithSSEB2("AES256")` and
`SSEB2WithAES256()`. In Rust a hand-built header is easy to omit or to combine with SSE-C, which B2 rejects.

## Proposed outcome
An `SseB2` value (algorithm `AES256`) accepted as an upload option and as a bucket default setting, applied
as the correct header or JSON field, and rejected locally when combined with an SSE-C key in the same call.

## Affected users and APIs
- Callers uploading or configuring buckets that need managed-key encryption.
- `b2_upload_file`, `b2_start_large_file`, `b2_copy_file` (header or body field) and
  `b2_create_bucket` / `b2_update_bucket` (`defaultServerSideEncryption`).
- Encryption fields on file-info responses.

## Constraints
- Omitting encryption does not mean "disable encryption": a bucket or service default can still apply.
- SSE-B2 and SSE-C in one call is an error, caught locally.
- Async (tokio + reqwest), Native API `/b2api/v4/`, no new dependencies.

## Open questions
- Whether the algorithm is an open enum. Recommended: an extensible `EncryptionAlgorithm` with `Aes256`
  and an `Unknown(String)` catch-all. Resolved in the spec.
