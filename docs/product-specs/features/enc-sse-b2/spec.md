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

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

This applies to the per-file APIs. Bucket default encryption is available through bucket CRUD.

**Evidence.** Verified live: AES256 upload/download metadata and a plaintext round trip with
length and SHA-1. Explicit SSE-B2 on copy and unknown-mode handling remain unverified live.
[Demo evidence](../../live-verification.md#encryption-and-copy).

## What it does
Lets a caller choose Backblaze-managed AES256 encryption for one upload (header
`X-Bz-Server-Side-Encryption: AES256` on `b2_upload_file`, body `serverSideEncryption`
`{ "mode": "SSE-B2", "algorithm": "AES256" }` on `b2_start_large_file`) or as a bucket default
(`defaultServerSideEncryption` `{ "mode": "SSE-B2", "algorithm": "AES256" }`), and reads the resulting
encryption mode from file info. A per-upload choice overrides an inherited default.

## What it does not do
No customer-key encryption (that is `enc-sse-c`); no key management (B2 holds the keys); no way to request
"no encryption" or to clear a bucket default (omission inherits the service or bucket default); no
client-wide writer default of SSE-C; no S3-style SSE headers; no retry policy (that is
`foundation/errors-retries`).

## Limits & caveats
AES256 is the only algorithm and SSE-B2/AES256 is the only value accepted as a bucket default. SSE-B2 and
SSE-C cannot be set in the same call, and a resumed large upload must match the mode and algorithm of the
unfinished file, or be refused when they cannot be verified. Custom file info plus name stays within the
7,000-byte limit (2,048 with SSE-B2, SSE-C or Object Lock). Reading an SSE-B2 file needs no key. Omitting encryption
means "use the bucket default", not "no encryption".

Sources: Go SDK usage guide, "Encrypt files server-side" (SSE-B2); B2 server-side encryption documentation;
blazer `base/base.go`, `internal/b2types/b2types.go`, `b2/writer.go`, `docs/b2-contracts.md`.

## Requirements

- **R1.** `EncryptionAlgorithm::Aes256` MUST serialize to exactly `AES256` and carry an `Unknown(String)`
  catch-all that round-trips on read (including serialization of read-back data). Writable request
  options cannot contain `Unknown`; converting a read value to a writable bucket default MUST fail
  locally with `InvalidConfig` and send no request. — Verify: `algorithm_wire_string`, `algorithm_unknown_roundtrip`
  and `unknown_algorithm_rejected_for_bucket_default`.
- **R2.** An upload with `SseB2` MUST send `X-Bz-Server-Side-Encryption: AES256` on `b2_upload_file`, and
  MUST send `"serverSideEncryption": { "mode": "SSE-B2", "algorithm": "AES256" }` in the
  `b2_start_large_file` body. It MUST NOT send the header on `b2_upload_part` (blazer sends it only on the
  start request; `b2/lock_wire_test.go` `TestWriterSSEB2PerRequestWireAndMetadata`). With no `SseB2` the
  header and body field MUST be absent. — Verify: `upload_sends_sse_b2_header`,
  `start_large_file_body_has_sse_b2_and_parts_do_not` and
  `no_option_sends_no_encryption`.
- **R3.** Bucket create and update MUST send `defaultServerSideEncryption`
  `{ "mode": "SSE-B2", "algorithm": "AES256" }` when set, and omit it when not supplied (omission keeps the
  existing default on update). A value read back from the bucket MUST NOT be re-sent unless the caller
  changed it. The only value that can be set is SSE-B2/AES256 (other modes are not constructible). — Verify:
  `bucket_default_sse_b2_body_and_omission` and `bucket_update_omits_default_when_unset`.
- **R4.** Supplying both `SseB2` and an SSE-C key in the same upload, copy or start-large-file call MUST fail
  locally with `InvalidConfig` and send no request. — Verify: `sse_b2_and_sse_c_conflict_rejected`
  (mock counts zero requests).
- **R5.** A per-upload `SseB2` MUST take precedence over an inherited writer or client default. — Verify:
  This SDK does not currently expose writer or client encryption defaults, so that precedence is not yet
  exercisable. Separately, `per_upload_encryption_overrides_bucket_default` verifies service bucket-default
  inheritance and a per-upload override.
- **R6.** File-info and listing parsing MUST expose `serverSideEncryption` as
  `Encryption::{ None, SseB2(alg), SseC(alg), Unknown(String) }`. A missing `serverSideEncryption`, or one
  whose `mode` is null or empty, MUST map to `None`; `mode` `SSE-B2` and `SSE-C` map to their variants.
  Bucket `defaultServerSideEncryption` is the envelope `{ isClientAuthorizedToRead, value }`; an
  unauthorized read or `value: { mode: null, algorithm: null }` MUST map to no default. — Verify:
  `file_info_encryption_parsing` and `bucket_default_encryption_envelope_parsing` against verbatim v4
  fixtures (including the null-mode value).
- **R7.** A resumed large upload MUST fail locally when the unfinished file's mode or algorithm differs from
  the requested one, and also when the unfinished file does not report them (cannot be verified), before
  any part is reused. — Verify: `resume_sse_b2_mismatched_encryption_rejected` and
  `resume_sse_b2_unverifiable_encryption_rejected`.
- **R8.** A B2 error on an encryption-bearing request MUST surface as a classified `Error` with `b2_code`,
  status and `request_id`; the SDK MUST NOT retry with a different mode. — Verify:
  `encryption_error_classified_no_mode_fallback`.
- **R9.** The option types MUST be `Clone + Debug + Send + Sync`. — Verify: `sse_b2_types_send_sync`.
- **R10.** `b2_copy_file` with `SseB2` as the destination MUST send `"destinationServerSideEncryption":
  { "mode": "SSE-B2", "algorithm": "AES256" }` in the body (recommendation, blazer silent, unverified live: reuses its body
  field name). — Verify: `copy_body_has_destination_sse_b2`.

## Design (Rust, async)

`Encryption` and `EncryptionAlgorithm` live in `core-types`. `SseB2` is a unit-like upload option consumed by
the `files-upload`, `large-multipart` and `files-server-side-copy` request builders; a shared
`EncryptionRequest` enum (`SseB2 | SseC(SseCustomerKey)`) makes a mixed call unrepresentable at the type
level, and the local conflict check (R4) covers the public builder path that accepts both options. Bucket
create and update carry an `Option<DefaultServerSideEncryption>` that is constructible only as SSE-B2/AES256.

## Blazer parity (verified against /tmp/blazer-main)

- Verified: header `X-Bz-Server-Side-Encryption: AES256` on `b2_upload_file` and none on `b2_upload_part`
  (`base/base.go` `addServerSideEncryptionHeaders`, `UploadFileWithSSEC`; `b2/lock_wire_test.go`); JSON shape
  `{ mode, algorithm }` with `mode` `SSE-B2` in `b2_start_large_file` (`internal/b2types/b2types.go`
  `ServerSideEncryption`, `StartLargeFileRequest`); `AES256` only and SSE-B2 + SSE-C rejected before any
  request (`base/base.go`); bucket default only SSE-B2/AES256, sent only when changed, nil omitted
  (`b2/b2.go` `canBeUsedAsBucketDefault`, `b2/baseline.go` update path, `b2/bucket_default_encryption_wire_test.go`);
  bucket response envelope and null-mode value (`b2types.go` `ServerSideEncryptionResponse`,
  `b2/bucket_empty_sse_test.go`); omission means bucket default (`docs/b2-contracts.md` "Encryption defaults
  and resume"); resume checks mode, algorithm and refuses when unverifiable (`b2/writer.go`
  `checkResumedEncryption`).
- Corrected: the earlier R2 described the large-file case ambiguously ("`b2_upload_part`-bearing starts"); the
  field goes only in the `b2_start_large_file` body.
- Rust recommendations, unverified live: `Unknown` handling beyond rejection on write, SSE-B2 on `b2_copy_file`
  (R10).

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Omission is not "disable" | R3, R5, "What it does not do" |
| SSE-B2 + SSE-C error caught locally | R4 |
| Async, v4, no new deps | R2, R9 |

## Open questions from the intent

- Open algorithm enum: resolved, `Aes256` plus `Unknown(String)`, read-only (rejected on write). (R1)
- SSE-B2 on copy: resolved, allowed via `destinationServerSideEncryption` (recommendation). (R10)
- Clearing a bucket default: resolved, unsupported; omission keeps it. (R3)

## Areas of concern

1. Wire-shape drift between the header form (upload) and the JSON form (bucket, large file) could silently
   skip encryption. Owner: Applied AI. Covered by R2, R3.
2. Callers may assume omission disables encryption; the docs state otherwise. Owner: Applied AI.
