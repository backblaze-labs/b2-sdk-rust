---
type: Spec
title: "Download a file version by file ID"
description: "Numbered requirements and design for exact-version download by file ID, with SSE-C support."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-download-by-id/intent.md
---

# Spec: Download a file version by file ID
From: [intent](intent.md) (Felipe Fumero). Status: ready for review.
Covers capability: `files.download_by_id`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: exact-version reads, ranges and missing-ID handling. The no-key SSE-C
error shape in R6 remains unverified live.
[Demo evidence](../../live-verification.md#files-and-native-urls).

## What it does
Streams one exact file version identified by its file ID through `b2_download_file_by_id`, returning the same
`DownloadReader` and metadata as `files-download-content`. When the version is SSE-C encrypted, the caller
supplies the key and the SDK sends the three SSE-C headers.

## What it does not do
No name resolution (that is `files-download-content`), no parallel chunking (`large-parallel-download`), no
file info lookup without a body (`files-metadata`), no key storage or key derivation, no transparent
decompression, no chunk-size or concurrency knobs.

## Limits & caveats
A file ID is immutable, so repeated reads return identical bytes unless the version is deleted, after which the
read fails with a 404 (blazer [b2/b2.go](https://github.com/Backblaze/blazer/blob/main/b2/b2.go) `NewReader` doc). Hiding a name leaves the pinned version readable by
ID (same doc). Reading a hide marker's own ID is not specified by blazer; the SDK performs no special-casing and
surfaces whatever API error B2 returns. B2 does not keep SSE-C keys; the same key used at upload is required.
Blazer's public `DownloadFileByID` is a single, unranged, unverified request; the Rust handle is the shared
`DownloadReader`, so range, strict validation and SHA-1 verification also apply here (stricter than blazer's
public by-ID call, same as its chunked reader).

Sources: blazer [base/base.go](https://github.com/Backblaze/blazer/blob/main/base/base.go) (`DownloadFileByIDWithSSEC`, `downloadFile`, `addServerSideEncryptionHeaders`,
`redactDownloadIDText`), [b2/b2.go](https://github.com/Backblaze/blazer/blob/main/b2/b2.go) (`DownloadFileByID`, `NewReader`), [b2/baseline.go](https://github.com/Backblaze/blazer/blob/main/b2/baseline.go) (`ssecToBase`,
`downloadFileByID`); Go SDK usage guide, "Download a version by file ID"; the SSE-C wire rules in the fact
sheet.

## Requirements

- **R1.** `files().download_by_id(&FileId, DownloadOptions) -> Result<DownloadReader, Error>` MUST issue `GET {downloadUrl}/b2api/v4/b2_download_file_by_id`
  with `fileId` as a query parameter (form-encoded as `QueryEscape` does) and the raw session token in
  `Authorization` plus `Accept-Encoding: identity`, returning the stream and metadata as in
  `files-download-content` R1. — Verify: `download_by_id_returns_stream_and_metadata`.
- **R2.** `FileId::new` MUST reject an empty ID with `InvalidConfig` before any request; the method accepts
  `&FileId` and URL-encodes its exact value in the query. — Verify: `file_id_constructor_rejects_empty` at
  the constructor boundary and `download_by_id_sends_exact_id` at the endpoint boundary.
- **R3.** The same range option (`files-download-content` R3), strict 200/206 validation (R4, R4a), gzip
  passthrough (R7), SHA-1 verification (R5, R6) and mid-stream resume (R8; resume re-requests the same file ID
  and the same SSE-C key) as `files-download-content` MUST apply, through the shared `DownloadReader` code path
  and the single `validate_range_reply` helper. — Verify: `by_id_shares_range_and_sha1_behavior` running the
  by-name range table against the by-ID entry point.
- **R4.** An `SseCustomerKey` option MUST add `X-Bz-Server-Side-Encryption-Customer-Algorithm: AES256`,
  `X-Bz-Server-Side-Encryption-Customer-Key` (base64 of the 32-byte key) and
  `X-Bz-Server-Side-Encryption-Customer-Key-Md5` (base64 of the MD5 digest of the key) to every request of the
  read, including ranged and resumed requests (blazer [base/base.go](https://github.com/Backblaze/blazer/blob/main/base/base.go) `addServerSideEncryptionHeaders`; header
  names verified there). — Verify: `sse_c_headers_sent_on_download` asserting the three headers, and on a
  resumed request.
- **R5.** A key whose length is not 32 bytes MUST be rejected locally with `InvalidConfig`; in practice the
  `SseCustomerKey` constructor of the shared SSE-C foundation enforces it (blazer [b2/ssec.go](https://github.com/Backblaze/blazer/blob/main/b2/ssec.go) `NewSSECKey`/`validate`: a nil or
  zero-value key is an error, not "no option"). — Verify: `sse_c_key_wrong_length_rejected`.
- **R6.** If B2 rejects a read of an SSE-C version for a missing or wrong customer key (including documented 403 `access_denied` for a wrong key), the SDK MUST
  return `ErrorKind::Api` preserving the server status and `b2_code`, MUST NOT expose any body bytes, and, when
  no key was supplied on the request, the error message MUST end with the fixed hint
  `(if this version is SSE-C encrypted, supply the key)`. This shape is a recommendation (blazer silent, unverified live). —
  Verify: `sse_c_required_but_missing_errors` and `sse_c_wrong_key_403_is_not_retried`.
- **R7.** The SSE-C key and its MD5 MUST use a redacting wrapper and MUST NOT appear in `Debug`, `Display`,
  errors or tracing; headers carrying them are marked sensitive; error text and logs for a by-ID request MUST
  also redact the file ID, the full request URL, the key and the key MD5 (blazer [base/base.go](https://github.com/Backblaze/blazer/blob/main/base/base.go)
  `redactDownloadIDText`, `logRequest`, `logResponse`). — Verify: `sse_c_key_canary_not_leaked` and
  `by_id_error_redacts_file_id`, counting each canary substring in all error and debug output as 0.
- **R8.** A 404 MUST surface as `ErrorKind::Api` with `status() == 404` (there is no separate `NotFound`
  variant) and a 401 `expired_auth_token` MUST refresh once through `foundation/transport-auth`. — Verify:
  `by_id_404_is_not_found`, `by_id_refreshes_once_on_401`.
- **R9.** Two reads of the same file ID after the visible version of its name changed MUST return the pinned
  version's bytes. — Verify: `by_id_pinned_across_name_change` with a mock that swaps the name's current ID.

## Design

`download_by_id` and `download_content` are two thin request builders feeding one `DownloadReader`
constructor; the difference is only URL construction. SSE-C is an `Option<SseCustomerKey>` on the shared download
options, set via `DownloadOptions::sse_customer_key`, with `SseCustomerKey` public at `b2_sdk::encryption::SseCustomerKey`; it owns base64 and MD5 header derivation. Errors flow through
`foundation/errors-retries`; the redaction helper is shared with the other file-ID-bearing endpoints.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Reuse by-name stream and verification | R3 (shared `DownloadReader`) |
| SSE-C key and file ID never leaked | R7 |
| Missing-key fails clearly | R6 |
| Offline testable | all Verify items via the mock transport |

## Open questions from the intent

All resolved (see the intent for sources):

- Progress and chunk-size knobs on the by-ID handle: one shared handle type; range and SSE-C options only. (R3)
- Missing SSE-C key: `ErrorKind::Api` plus a fixed hint, no bytes. (R6)
- Pinned version deleted: 404 as `ErrorKind::Api`. (R8)

## Areas of concern

1. The by-name and by-ID paths must not diverge; a duplicated validator would let one accept a bad 206.
   Owner: Applied AI. Covered by R3.
2. SSE-C key handling is a secret boundary, and the file ID is sensitive in logs. Owner: Applied AI / security
   reviewer. Covered by R4-R7.
3. The missing-key error shape is not confirmed by blazer or a live account. Owner: Applied AI. Covered by R6
   (preserve the actual status; B2 documents 403 for an incorrect key).
