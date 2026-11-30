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
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `files.download_by_id`.

## What it does
Streams one exact file version identified by its file ID through `b2_download_file_by_id`, returning the same
`DownloadReader` and metadata as `files-download-content`. When the version is SSE-C encrypted, the caller
supplies the key and the SDK sends the three SSE-C headers.

## What it does not do
No name resolution (that is `files-download-content`), no parallel chunking (`large-parallel-download`), no
file info lookup without a body (`files-metadata`), no key storage or key derivation, no transparent gzip
decoding.

## Limits & caveats
A file ID is immutable, so repeated reads return identical bytes unless the version is deleted. A hide marker
has no content and a read by its ID is an error. B2 does not keep SSE-C keys; the same key used at upload is
required. The Go `DownloadFileByID` returns a plain reader without progress or verify knobs; the Rust handle
is a single shared type, so those options are available and simply not required.

Sources: Go SDK usage guide, "Download a version by file ID"; the SSE-C wire rules in the fact sheet.

## Requirements

- **R1.** `files().download_by_id(file_id, opts)` MUST issue `GET {downloadUrl}/b2api/v4/b2_download_file_by_id`
  with `fileId` as a query parameter and the token in `Authorization`, returning the stream and metadata as in
  `files-download-content` R1. — Verify: `download_by_id_returns_stream_and_metadata`.
- **R2.** The file ID MUST be validated as non-empty and URL-encoded in the query; an empty ID MUST return
  `InvalidConfig` without a request. — Verify: `download_by_id_rejects_empty_id`.
- **R3.** The same range option, strict 200/206 validation, gzip passthrough, SHA-1 verification and mid-stream
  resume as `files-download-content` MUST apply, through the shared `DownloadReader` code path. — Verify:
  `by_id_shares_range_and_sha1_behavior` running the by-name range table against the by-ID entry point.
- **R4.** An `SseCKey` option MUST add `X-Bz-Server-Side-Encryption-Customer-Algorithm: AES256`,
  `...-Customer-Key` (base64 of the 32-byte key) and `...-Customer-Key-Md5` (base64 MD5 of the key). — Verify:
  `sse_c_headers_sent_on_download` asserting the three headers.
- **R5.** A key whose length is not 32 bytes MUST be rejected locally with `InvalidConfig`. — Verify:
  `sse_c_key_wrong_length_rejected`.
- **R6.** If B2 reports the version needs a customer key that was not supplied (400 `bad_request`), the SDK MUST
  return a typed error identifying the missing key and MUST NOT expose any body bytes. — Verify:
  `sse_c_required_but_missing_errors`.
- **R7.** The SSE-C key MUST use a redacting wrapper and MUST NOT appear in `Debug`, `Display`, errors or
  tracing; headers carrying it are marked sensitive. — Verify: `sse_c_key_canary_not_leaked` counting the canary
  substring in all error and debug output as 0.
- **R8.** A 404 `not_found` MUST map to the typed `NotFound` classification and a 401 `expired_auth_token`
  MUST refresh once through `foundation/transport-auth`. — Verify: `by_id_404_is_not_found`,
  `by_id_refreshes_once_on_401`.
- **R9.** Two reads of the same file ID after the visible version of its name changed MUST return the pinned
  version's bytes. — Verify: `by_id_pinned_across_name_change` with a mock that swaps the name's current ID.

## Design

`download_by_id` and `download_content` are two thin request builders feeding one `DownloadReader`
constructor; the difference is only URL construction. SSE-C is an `Option<SseCKey>` on the shared download
options; `SseCKey` lives with `enc-sse-c` and owns base64 and MD5 header derivation. Errors flow through
`foundation/errors-retries`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Reuse by-name stream and verification | R3 (shared `DownloadReader`) |
| SSE-C key never leaked | R7 |
| Missing-key fails clearly | R6 |
| Offline testable | all Verify items via the mock transport |

## Open questions from the intent

- Progress and chunk-size knobs on the by-ID handle: resolved — one shared handle type, range option exposed.
  (R3)

## Areas of concern

1. The by-name and by-ID paths must not diverge; a duplicated validator would let one accept a bad 206.
   Owner: Applied AI. Covered by R3.
2. SSE-C key handling is a secret boundary. Owner: Applied AI / security reviewer. Covered by R4-R7.
