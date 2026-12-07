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

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: upload/download and the re-key case with a destination ID (R13). The
key-ID validation rules, redaction, and resume rejection paths remain offline coverage.
[Demo evidence](../../live-verification.md#encryption-and-copy).

## What it does
Defines `SseCustomerKey`, built from a 32-byte key (and optional caller-chosen key ID), which produces the
three SSE-C headers (`X-Bz-Server-Side-Encryption-Customer-Algorithm: AES256`,
`X-Bz-Server-Side-Encryption-Customer-Key` base64, `X-Bz-Server-Side-Encryption-Customer-Key-Md5` base64 of
the raw 16-byte MD5) and the equivalent JSON object for the body-carried calls. The key is accepted on
upload (`b2_upload_file`, `b2_start_large_file`, `b2_upload_part`), download (by name and by ID, GET and
HEAD), and copy (`b2_copy_file`: source key and, to re-key, a distinct destination key). The same key is
required to read the data back. Metadata of an SSE-C file is read with a keyed HEAD download; native
`b2_get_file_info` sends no key.

## What it does not do
No key generation, storage, rotation or escrow (B2 does not keep the key, and neither does the SDK); no
SSE-B2 (that is `enc-sse-b2`); no client-wide default SSE-C key; no SSE-C on `b2_copy_part` or Compose
output (see `large-compose-mixed`); no key-ID-based key lookup; no retry policy (that is
`foundation/errors-retries`).

## Limits & caveats
Key length is exactly 32 bytes. Losing the key makes the data unrecoverable. SSE-C and SSE-B2 cannot be
combined in one call. Custom file info plus name is limited to 2,048 bytes with SSE-C, and at most 10 file-info
entries including `sse_c_key_id`. For large-file resume the caller must pass the original key and the same
key ID; B2 rejects a wrong key on parts it receives but cannot check one when every existing part is skipped,
so a key-derived fingerprint or a reused ID is unsafe. The key ID is a caller label, visible file metadata
(`sse_c_key_id`), not a secret, and never derived from the key. SSE-C requests must use HTTPS (guaranteed by
host validation).

Sources: Go SDK usage guide, "SSE-C"; Rust research note section 3.8 (secrecy, zeroize, MD5 protocol
checksum); B2 server-side encryption documentation; blazer `b2/ssec.go`, `base/base.go`, `b2/copy.go`,
`b2/writer.go`, `docs/b2-contracts.md` ("SSE-C keys and identity", "Encryption defaults and resume").

## Requirements

- **R1.** `SseCustomerKey::new([u8; 32])` and `try_from(&[u8])` MUST accept exactly 32 bytes and return
  `InvalidConfig` for any other length without echoing the input. `SseCustomerKey` MUST NOT implement
  `Default`, so a zero-value key cannot exist. — Verify: `sse_c_key_length_enforced` with lengths 0, 31, 32,
  33, and `sse_c_has_no_default` (compile-fail).
- **R2.** The SDK MUST compute the headers itself: algorithm `AES256`, key base64 (standard alphabet,
  padded), and key-MD5 as base64 of the raw 16-byte MD5; callers MUST NOT be able to supply a mismatched
  digest. — Verify: `sse_c_headers_known_answer` with a fixed test key and independently derived base64
  and MD5 values.
- **R3.** `SseCustomerKey` MUST wrap the key in `secrecy::SecretBox<[u8; 32]>`, zeroize on drop, and MUST
  NOT implement `Serialize`, `Display` or a derived `Debug`; its manual `Debug` MUST print
  `SseCustomerKey([REDACTED])` (the key ID is not shown either, to keep the impl uniform). — Verify:
  `sse_c_debug_is_redacted` and `sse_c_not_serializable` (compile-fail).
- **R4.** The key and key-MD5 header values MUST be created with `HeaderValue::set_sensitive(true)` on every
  request that carries them. — Verify: `sse_c_headers_marked_sensitive` inspecting the built request.
- **R5.** A canary test MUST seed a recognizable key, exercise upload, download, copy, info and each error
  path (including B2 errors that echo headers or a JSON body), and assert the key's base64, hex and MD5
  (base64 and hex) forms occur zero times in `Debug`, `Display`, error strings, `tracing` output and the mock
  transport's debug log. The key MD5 is a fingerprint of the key and is redacted exactly like the key. —
  Verify: `sse_c_canary_no_leak`.
- **R6.** Wire placement MUST be: upload (`b2_upload_file`), `b2_upload_part`, download-by-name and
  download-by-ID (GET and HEAD) send the three headers above; `b2_start_large_file` sends
  `"serverSideEncryption": { "mode": "SSE-C", "algorithm": "AES256", "customerKey": <base64>,
  "customerKeyMd5": <base64> }` in the JSON body; `b2_copy_file` sends the source key as
  `sourceServerSideEncryption` and the destination key as `destinationServerSideEncryption`, each in that
  same JSON shape. Native `b2_get_file_info` MUST NOT carry the headers (its body is only `fileId`);
  metadata of an SSE-C file is read with a keyed HEAD download. A call with no key sends none of these. —
  Verify: `sse_c_wire_on_single_start_and_parts`, `sse_c_headers_sent_on_download`,
  `sse_c_headers_are_used_for_by_name_downloads`, `keyed_head_by_id_and_name_requires_the_customer_key`,
  `get_file_info_sends_no_ssec_but_keyed_head_does`, and the server-side-copy wire tests.
- **R7.** Supplying an SSE-C key together with SSE-B2 in one call MUST fail locally with `InvalidConfig`
  and send no request. — Verify: `sse_c_with_sse_b2_rejected`.
- **R8.** The optional key ID is a caller-chosen label, MUST NOT be derived from the key, and the SDK MUST NOT
  offer an API that derives it. `KeyId::new` MUST reject an empty string and any control character
  (including CR/LF). When attaching an ID to a key, `SseCustomerKey::with_key_id` MUST reject values
  containing the raw key or its base64, hex, MD5-base64 or MD5-hex form, including unpadded or URL-safe
  base64 encodings; it has no length cap of its own (the 2,048-byte file-info budget in the upload path bounds it). Blazer
  imposes no format, so these Rust validation rules remain unverified live. On upload the ID MUST be stored as
  the `sse_c_key_id` file-info entry for every SSE-C upload that has one; before any request an upload MUST
  reject caller file info that carries `sse_c_key_id` in any letter case with a conflicting value or for a key
  without an ID, and MUST reject more than 10 entries after the ID is added (blazer `b2/writer.go`
  `ssecFileInfo`). — Verify: `key_id_validation`, `key_id_never_key_derived`,
  `upload_rejects_conflicting_key_id_info` and `upload_rejects_too_many_info_entries`.
- **R9.** Large-file resume MUST be refused locally unless all of these hold: the unfinished file reports
  mode `SSE-C` and algorithm `AES256`; the key has a key ID; the unfinished file's `sse_c_key_id` file-info
  entry exists and equals it; and, when the listing reports a key MD5, it equals the supplied key's MD5. An
  unfinished SSE-C file with no key supplied MUST also be refused. The reported key MD5 is kept
  crate-private with a redacting `Debug` and is never exposed publicly. — Verify:
  `resume_requires_same_key_id`, `resume_rejects_missing_key_id`, `resume_rejects_mismatched_key_md5` and
  `resume_rejects_ssec_file_without_key`.
- **R10.** Reading an SSE-C file without a key, or with a wrong key, MUST surface B2's rejection as a
  classified `Error` (status, `b2_code`, `request_id`) with `is_retryable() == false`, and MUST NOT retry
  without the headers. — Verify: `wrong_key_download_error_classified`.
- **R11.** The SDK MUST NOT accept an SSE-C key as a client or writer default; a key is per request and is
  never retained by `Client`, a bucket handle or an object handle. — Verify:
  `sse_c_default_rejected_at_compile_time` (compile-fail).
- **R12.** Any request or response diagnostic (logs, `tracing`, mock transport debug) MUST redact header
  values and JSON fields by name after JSON decoding, matching case-insensitively, at any nesting depth and
  after unescaping, for every name that, lowercased with `-` and `_` removed, contains `customerkey`
  (`customerKey`, `customerKeyMd5`, `X-Bz-Server-Side-Encryption-Customer-Key`,
  `X-Bz-Server-Side-Encryption-Customer-Key-Md5`), not by raw-text search. Response parsing MUST drop a
  `customerKey` value if a server echoes it. — Verify: `redaction_matches_decoded_field_names` (casing,
  nesting and escaped names such as `\u0063ustomerKey`) and `response_parse_drops_echoed_customer_key`.
- **R13.** A copy that re-keys MUST decrypt the source with the source key and encrypt the destination with
  the destination key. When the destination key's ID differs from the source's `sse_c_key_id`, the copy MUST
  use `REPLACE` metadata with the source content type and file info, swap in the destination's
  `sse_c_key_id`, or remove the entry when the destination key has no ID (blazer `b2/copy.go`
  `prepareCopySSECMetadata`); it fails locally if the source content type cannot be determined. The metadata
  mechanics are shared with `files-server-side-copy`. — Verify: `copy_rekey_swaps_key_id` and
  `copy_rekey_without_destination_id_removes_entry`. The [live verification](../../live-verification.md#encryption-and-copy) run (#50) verified
  that a re-keyed copy used the destination ID, decrypted with the destination key, and refused the source
  key. The no-destination-ID case and the exact outgoing metadata directive remain offline evidence.

## Design (Rust, async)

`SseCustomerKey { key: SecretBox<[u8; 32]>, id: Option<KeyId> }` lives in `src/encryption/`. Its `new`
derives the base64 key and the MD5 once (`md-5`, isolated to this module and annotated as a protocol
checksum, not key derivation) into a private `SseCHeaders` that holds sensitive `HeaderValue`s and the JSON
form used by the body-carried calls. Request builders take `Option<&SseCustomerKey>` (or a typed
`EncryptionRequest::SseC`), insert the headers or body object, and never log them. Copy uses a
`CopySseC { source, destination }` pair. The unified `EncryptionRequest` enum shared with `enc-sse-b2` makes
the SSE-B2 plus SSE-C combination unrepresentable on the typed path; R7 covers the lenient builder path. The
key bytes are never cloned into a non-zeroizing buffer: the base64 string is built into a `Zeroizing<String>`
and dropped after the header or body value is created.

## Blazer parity (verified against /tmp/blazer-main)

- Verified: three header names and values, base64 of the raw key and base64 of the raw 16-byte MD5
  (`base/base.go` `addServerSideEncryptionHeaders`; `b2/ssec.go` `encoded`); exactly 32 bytes
  (`b2/ssec.go` `NewSSECKey`); headers on upload, `b2_upload_part` and download GET/HEAD
  (`base/base.go` `UploadFileWithSSEC`, `UploadPartWithSSEC`, `downloadFile`); JSON body on
  `b2_start_large_file` and `b2_copy_file` with `mode`, `algorithm`, `customerKey`, `customerKeyMd5`
  (`internal/b2types/b2types.go` `ServerSideEncryption`, `StartLargeFileRequest`, `CopyFileRequest`; mode
  `SSE-C` in `b2/baseline.go` `ssecToBase`); the key is per request, never retained or a default
  (`b2/ssec.go`, `b2/writer.go` `WithSSECKey`); a key's formatters print `[REDACTED]` for every verb
  (`b2/ssec.go`); redaction by decoded field name containing `customerkey` (`base/base.go`
  `sensitiveLogField`, `redactSensitiveJSON`) and the MD5 is also kept out of logs and errors
  (`docs/b2-contracts.md`); echoed `customerKey` is dropped (`base/base.go` `fileEncryptionMetadata`);
  `sse_c_key_id` is a caller label never derived from the key (`docs/b2-contracts.md`, `b2/ssec.go`); resume
  rules, copy re-key and the 10-entry/conflicting-ID checks (`b2/writer.go` `checkResumedEncryption`,
  `ssecFileInfo`; `b2/copy.go`); an explicit nil key and a zero-value key fail before any request
  (`docs/b2-contracts.md`, `b2/ssec.go` `validate`).
- Corrected: copy does not use `X-Bz-Copy-Source-Server-Side-Encryption-Customer-*` headers; blazer sends
  the keys in the `b2_copy_file` JSON body. `b2_get_file_info` carries no key (blazer reads SSE-C metadata
  with a keyed HEAD download, `b2/b2.go` `getObject`). `b2_copy_part` is dropped from scope. The earlier
  128-byte, control-character and "differs from any hash" key-ID rules are replaced by R8 (blazer has no
  length cap; the "never derive" rule is stated as an API rule, not an untestable value check).
- Rust recommendations, unverified live: `KeyId` empty/control-character rejection, the tripwire against IDs equal
  to the key's encodings, `SecretBox`/`zeroize` mechanics, `set_sensitive` headers.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Key never printed or logged, zeroized | R3, R4, R5, R12 |
| MD5 is a protocol checksum only | R2, Design (isolated module and comment) |
| SSE-C + SSE-B2 error, no default | R7, R11 |
| Async, v4 | R6 |

## Open questions from the intent

- Secret and MD5 crates: resolved, `secrecy` + `zeroize` and `md-5` isolated to one module. (R2, R3)
- Key ID validation: resolved, optional caller label, non-empty, no control characters, never key-derived,
  no separate length cap. Rust recommendation, covered offline and unverified live. (R8)
- `b2_copy_part` key: resolved, out of scope. (scope boundary)

## Areas of concern

1. Key leakage is the dominant risk: a single `{:?}` on a request or error that embeds the raw header would
   expose the key. Owner: Applied AI / security reviewer. Covered by R3, R4, R5, R12.
2. Resume with a wrong or reused key ID cannot be detected by B2 and yields mixed-key parts. Owner:
   Applied AI. Covered by R9; documented in `large-resume`.
3. Compromised or lost caller keys are unrecoverable by design; the docs state this. Owner: Applied AI.
4. The key MD5 is a fingerprint of the key and could leak through a response echo or log. Owner: Applied AI /
   security reviewer. Covered by R5, R12.
