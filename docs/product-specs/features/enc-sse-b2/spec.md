---
type: Spec
title: "SSE-B2 server-side encryption"
description: "Numbered requirements and design for Backblaze-managed AES256 encryption on upload and bucket default."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/enc-sse-b2/intent.md
---

# Spec: SSE-B2 server-side encryption
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `enc.sse_b2`.

## What it does
Lets a caller choose Backblaze-managed AES256 encryption for one upload (header
`X-Bz-Server-Side-Encryption: AES256`) or as a bucket default (`defaultServerSideEncryption`
`{ "mode": "SSE-B2", "algorithm": "AES256" }`), and reads the resulting encryption mode from file info.
A per-upload choice overrides an inherited default.

## What it does not do
No customer-key encryption (that is `enc-sse-c`); no key management (B2 holds the keys); no way to request
"no encryption" (omission inherits the service or bucket default); no client-wide writer default of SSE-C;
no S3-style SSE headers; no retry policy (that is `foundation/errors-retries`).

## Limits & caveats
AES256 is the only algorithm. SSE-B2 and SSE-C cannot be set in the same call, and a resumed large upload
must match the mode and algorithm of the unfinished file. Custom file info plus name stays within the
7,000-byte limit (2,048 with SSE-C or Object Lock). Reading an SSE-B2 file needs no key.

Sources: Go SDK usage guide, "Encrypt files server-side" (SSE-B2); B2 server-side encryption documentation.

## Requirements

- **R1.** `EncryptionAlgorithm::Aes256` MUST serialize to exactly `AES256` and carry an `Unknown(String)`
  catch-all. — Verify: `algorithm_wire_string` and `algorithm_unknown_roundtrip`.
- **R2.** An upload with `SseB2` MUST send `X-Bz-Server-Side-Encryption: AES256` on `b2_upload_file`
  and `b2_upload_part`-bearing large-file starts via the `b2_start_large_file` `serverSideEncryption`
  field. — Verify: `upload_sends_sse_b2_header` and `start_large_file_body_has_sse_b2`.
- **R3.** Bucket create and update MUST send `defaultServerSideEncryption` with
  `{ "mode": "SSE-B2", "algorithm": "AES256" }` when set, and omit it when not supplied (omission keeps
  the existing default on update). — Verify: `bucket_default_sse_b2_body` and
  `bucket_update_omits_default_when_unset`.
- **R4.** Supplying both `SseB2` and an SSE-C key in the same upload, copy or start-large-file call MUST fail
  locally with `InvalidArgument` and send no request. — Verify: `sse_b2_and_sse_c_conflict_rejected`
  (mock counts zero requests).
- **R5.** A per-upload `SseB2` MUST take precedence over an inherited writer or client default. — Verify:
  `explicit_encryption_overrides_default`.
- **R6.** File-info and listing parsing MUST expose `serverSideEncryption` as
  `Encryption::{ None, SseB2(alg), SseC(alg), Unknown(String) }`. — Verify:
  `file_info_encryption_parsing` against a verbatim v4 fixture.
- **R7.** A resumed large upload MUST fail locally when the unfinished file's mode or algorithm differs from
  the requested one. — Verify: `resume_mismatched_encryption_rejected`.
- **R8.** A B2 error on an encryption-bearing request MUST surface as a classified `Error` with `b2_code`,
  status and `request_id`; the SDK MUST NOT retry with a different mode. — Verify:
  `encryption_error_classified_no_mode_fallback`.
- **R9.** The option types MUST be `Clone + Debug + Send + Sync`. — Verify: `sse_b2_types_send_sync`.

## Design (Rust, async)

`Encryption` and `EncryptionAlgorithm` live in `core-types`. `SseB2` is a unit-like upload option consumed by
the `files-upload`, `large-multipart` and `files-server-side-copy` request builders; a shared
`EncryptionRequest` enum (`SseB2 | SseC(SseCustomerKey)`) makes a mixed call unrepresentable at the type
level, and the local conflict check (R4) covers the public builder path that accepts both options. Bucket
create and update carry an `Option<DefaultServerSideEncryption>`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Omission is not "disable" | R3, R5, "What it does not do" |
| SSE-B2 + SSE-C error caught locally | R4 |
| Async, v4, no new deps | R2, R9 |

## Open questions from the intent

- Open algorithm enum: resolved, `Aes256` plus `Unknown(String)`. (R1)

## Areas of concern

1. Wire-shape drift between the header form (upload) and the JSON form (bucket, large file) could silently
   skip encryption. Owner: Applied AI. Covered by R2, R3.
2. Callers may assume omission disables encryption; the docs state otherwise. Owner: Applied AI.
