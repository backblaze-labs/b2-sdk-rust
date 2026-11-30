---
type: Spec
title: "SSE-C customer-key server-side encryption"
description: "Numbered requirements and design for the SSE-C key type, headers on upload, download, copy and info, and resume key IDs."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/enc-sse-c/intent.md
---

# Spec: SSE-C customer-key server-side encryption
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `enc.sse_c`.

## What it does
Defines `SseCustomerKey`, built from a 32-byte key (and optional opaque key ID), which produces the three
SSE-C headers (`...-Customer-Algorithm: AES256`, `...-Customer-Key` base64, `...-Customer-Key-Md5` base64
of the raw 16-byte MD5). The key is accepted on upload, download (by name and by ID), file info, and copy
(source key and, to re-key, a distinct destination key). The same key is required to read the data back.

## What it does not do
No key generation, storage, rotation or escrow (B2 does not keep the key, and neither does the SDK); no
SSE-B2 (that is `enc-sse-b2`); no client-wide default SSE-C key; no SSE-C option on Compose output (see
`large-compose-mixed`); no key-ID-based key lookup; no retry policy (that is `foundation/errors-retries`).

## Limits & caveats
Key length is exactly 32 bytes. Losing the key makes the data unrecoverable. SSE-C and SSE-B2 cannot be
combined in one call. Custom file info plus name is limited to 2,048 bytes with SSE-C. For large-file
resume the caller must pass the original key and the same non-empty key ID; a key-derived fingerprint or a
reused ID is unsafe because B2 cannot validate a key against parts the SDK skips. Key IDs are visible file
metadata (`sse_c_key_id`), not secrets. SSE-C requests must use HTTPS (guaranteed by host validation).

Sources: Go SDK usage guide, "SSE-C"; Rust research note §3.8 (secrecy, zeroize, MD5 protocol checksum);
B2 server-side encryption documentation.

## Requirements

- **R1.** `SseCustomerKey::new([u8; 32])` and `try_from(&[u8])` MUST accept exactly 32 bytes and return
  `InvalidArgument` for any other length without echoing the input. — Verify: `sse_c_key_length_enforced`
  with lengths 0, 31, 32, 33.
- **R2.** The SDK MUST compute the headers itself: algorithm `AES256`, key base64 (standard alphabet,
  padded), and key-MD5 as base64 of the raw 16-byte MD5; callers MUST NOT be able to supply a mismatched
  digest. — Verify: `sse_c_headers_known_answer` with a fixed test key and independently derived base64
  and MD5 values.
- **R3.** `SseCustomerKey` MUST wrap the key in `secrecy::SecretBox<[u8; 32]>`, zeroize on drop, and MUST
  NOT implement `Serialize`, `Display` or a derived `Debug`; its manual `Debug` MUST print `[REDACTED]`
  (the key ID is not shown either, to keep the impl uniform). — Verify: `sse_c_debug_is_redacted` and
  `sse_c_not_serializable` (compile-fail).
- **R4.** The key and key-MD5 headers MUST be created with `HeaderValue::set_sensitive(true)` on every
  request that carries them. — Verify: `sse_c_headers_marked_sensitive` inspecting the built request.
- **R5.** A canary test MUST seed a recognizable key, exercise upload, download, copy, info and each error
  path (including B2 errors that echo headers), and assert the key's base64, hex and MD5 forms occur zero
  times in `Debug`, `Display`, error strings, `tracing` output and the mock transport's debug log. —
  Verify: `sse_c_canary_no_leak`.
- **R6.** Upload, `b2_start_large_file`, `b2_upload_part`, download-by-name, download-by-ID, `b2_get_file_info`
  and `b2_copy_file`/`b2_copy_part` MUST send the three headers when a key is supplied, and a copy MUST send
  the source key in the `X-Bz-Copy-Source-Server-Side-Encryption-Customer-*` headers and the destination
  key in the standard headers. — Verify: `sse_c_headers_on_each_operation` (table-driven against the mock).
- **R7.** Supplying an SSE-C key together with SSE-B2 in one call MUST fail locally with `InvalidArgument`
  and send no request. — Verify: `sse_c_with_sse_b2_rejected`.
- **R8.** An optional key ID MUST be stored as the `sse_c_key_id` file-info entry on upload; it MUST be
  non-empty, at most 128 bytes, free of CR/LF and control characters, and MUST differ from any value
  derivable as a hash of the key. Large-file resume MUST require the same non-empty ID and reject a
  mismatch locally. — Verify: `key_id_validation`, `resume_requires_same_key_id`,
  `resume_rejects_missing_key_id`.
- **R9.** Reading an SSE-C file without a key, or with a wrong key, MUST surface B2's rejection as a
  classified `Error` (status, `b2_code`, `request_id`) with `is_retryable() == false`, and MUST NOT retry
  without the headers. — Verify: `wrong_key_download_error_classified`.
- **R10.** The SDK MUST NOT accept an SSE-C key as a client or writer default. — Verify:
  `sse_c_default_rejected_at_compile_time` (compile-fail).

## Design (Rust, async)

`SseCustomerKey { key: SecretBox<[u8; 32]>, id: Option<KeyId> }` lives in `src/encryption/`. Its `new`
derives the base64 key and the MD5 once (`md-5`, isolated to this module and annotated as a protocol
checksum, not key derivation) into a private `SseCHeaders` that holds sensitive `HeaderValue`s. Request
builders take `Option<&SseCustomerKey>` (or a typed `EncryptionRequest::SseC`), insert the headers, and
never log them. Copy uses a `CopySseC { source, destination }` pair. The unified `EncryptionRequest` enum
shared with `enc-sse-b2` makes the SSE-B2 plus SSE-C combination unrepresentable on the typed path; R7
covers the lenient builder path. The key bytes are never cloned into a non-zeroizing buffer: the base64
string is built into a `Zeroizing<String>` and dropped after the header is created.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Key never printed or logged, zeroized | R3, R4, R5 |
| MD5 is a protocol checksum only | R2, Design (isolated module and comment) |
| SSE-C + SSE-B2 error, no default | R7, R10 |
| Async, v4 | R6 |

## Open questions from the intent

- Secret and MD5 crates: resolved, `secrecy` + `zeroize` and `md-5` isolated to one module. (R2, R3)
- Key ID validation: resolved, non-empty, at most 128 bytes, no control characters. (R8)

## Areas of concern

1. Key leakage is the dominant risk: a single `{:?}` on a request or error that embeds the raw header would
   expose the key. Owner: Applied AI / security reviewer. Covered by R3, R4, R5.
2. Resume with a wrong or reused key ID cannot be detected by B2 and yields mixed-key parts. Owner:
   Applied AI. Covered by R8; documented in `large-resume`.
3. Compromised or lost caller keys are unrecoverable by design; the docs state this. Owner: Applied AI.
