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
- `b2_upload_file` (header `X-Bz-Server-Side-Encryption`), `b2_start_large_file` (body field
  `serverSideEncryption`), `b2_copy_file` (body field `destinationServerSideEncryption`) and
  `b2_create_bucket` / `b2_update_bucket` (`defaultServerSideEncryption`).
- Encryption fields on file-info responses (`serverSideEncryption`).

## Constraints
- Omitting encryption does not mean "disable encryption": a bucket or service default can still apply.
- SSE-B2 and SSE-C in one call is an error, caught locally.
- Async (tokio + reqwest), Native API `/b2api/v4/`, no new dependencies.

## Open questions
All resolved; each is restated as a decision in the spec.
- Open algorithm enum. Resolved: an extensible `EncryptionAlgorithm` with `Aes256` and an `Unknown(String)`
  catch-all on read; writing `Unknown` is rejected locally (blazer requires `AES256`, `base/base.go`
  `addServerSideEncryptionHeaders`).
- Whether `SseB2` is allowed on copy. Resolved: yes, as `destinationServerSideEncryption` in the
  `b2_copy_file` body. Blazer's `Copy` only exposes SSE-C keys (`b2/copy.go`), so this is a recommendation
  that reuses blazer's copy body field names. Explicit SSE-B2 on copy remains unverified live.
- Clearing a bucket default. Resolved: not supported; omission keeps the default on update, and only
  SSE-B2/AES256 is accepted as a default (blazer `b2/b2.go` `canBeUsedAsBucketDefault`).
