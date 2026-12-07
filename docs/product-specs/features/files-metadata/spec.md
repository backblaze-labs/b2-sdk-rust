---
type: Spec
title: "Reading file metadata without downloading"
description: "Numbered requirements and design for typed file metadata by ID and by name, including SSE-C and large-file checksum rules."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-metadata/intent.md
---

# Spec: Reading file metadata without downloading
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `files.metadata`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: unfinished IDs returned HTTP 404 `not_found` from `b2_get_file_info`.
See #111 for the corresponding spec correction.
[Demo evidence](../../live-verification.md#files-and-native-urls).

## What it does
Reads a file's metadata through `b2_get_file_info` by file ID, and by name through a one-result
`b2_list_file_names` probe whose single entry already carries the metadata (blazer `base.GetFileInfoByName`). Returns size, content type, SHA-1 (or its
absence), custom file info, upload timestamp, state (action) and, where reported, encryption and
retention fields. Takes no SSE-C key.

## What it does not do
No body download (`files-download-content`, `files-download-by-id`); no metadata mutation; no retention or
legal-hold updates (`lock-per-file-retention`, `lock-legal-hold`); no listing (`files-list`); no
checksum verification (that happens on full downloads); no retry policy (`foundation/errors-retries`).

## Limits & caveats
Large files report `contentSha1: none`; the whole-file checksum, if present, is `large_file_sha1` in the
custom info, and the SDK exposes that distinction rather than a fake SHA-1. Neither `b2_get_file_info` nor the by-name list probe sends SSE-C headers in blazer (`base.GetFileInfo`,
`base.GetFileInfoByName`); the response reports `serverSideEncryption` (mode, algorithm, `customerKeyMd5`)
and the SDK retains only those three non-secret fields. Blazer's keyed read, `Object.Attrs(ctx, key)`, is a
download-by-name request, not covered here (`files-download-content`, `enc-sse-c`); whether B2 itself would
refuse `b2_get_file_info` for an SSE-C file is not shown by blazer and is a recommendation: send no key and
surface any server error classified. A by-name lookup names the current visible version only: a name whose
newest version is a hide marker, a missing name, an empty name and a name that merely shares a prefix are all
not-found (blazer returns `fs.ErrNotExist`); a hide marker is reachable only by ID, where state is `hide`. `LastModified` maps from
millisecond timestamps. `b2_get_file_info` returns `404 not_found` for an unfinished large-file ID.
Unfinished upload metadata, including state `start`, is available through
`b2_list_unfinished_large_files`; its uploaded parts are available through `b2_list_parts`.
Custom info is returned as the `fileInfo` map is delivered,
with no decoding (blazer `GetFileInfoResponse.Info`). Retention and legal hold arrive in the
`isClientAuthorizedToRead` envelope; when not authorized they are reported as unreadable, never as unset.
See `enc-sse-c` for key handling.

## Requirements

- **R1.** `info_by_id` MUST send `b2_get_file_info` (`/b2api/v4/`) with `fileId` and parse `fileId`,
  `fileName`, `bucketId`, `contentLength`, `contentType`, `contentSha1`, `contentMd5`, `fileInfo`,
  `uploadTimestamp` and `action` (blazer `b2types.GetFileInfoResponse`). — Verify:
  `info_by_id_parses_v4_fixture` using a verbatim fixture.
- **R2.** `info_by_name` MUST send one `b2_list_file_names` with `bucketId`, `maxFileCount: 1`,
  `startFileName` and `prefix` both equal to the name, accept the first entry only if its `fileName` equals
  the name exactly, and return that entry's metadata without a second call; an empty name, a missing name,
  a hidden name or a prefix-only match MUST return a classified not-found error. — Verify:
  `info_by_name_exact_match_and_not_found` including a name that is a prefix of another, a hidden name and
  an empty name (zero requests for the empty name).
- **R3.** A large file's `contentSha1: "none"` MUST be modeled as absent, and `large_file_sha1` from
  custom info MUST be exposed separately. — Verify: `large_file_sha1_distinct_from_content_sha1`.
- **R4.** The state MUST be an extensible enum (`start`, `upload`, `copy`, `hide`, `folder`, plus a
  catch-all that preserves the raw string). `b2_get_file_info` on an unfinished large-file ID MUST
  return not-found. Obtain unfinished metadata, including `start`, through
  `b2_list_unfinished_large_files` and part metadata through `b2_list_parts`. — Verify:
  `state_enum_preserves_unknown` and
  `simulator_unfinished_metadata_is_listed_but_file_info_returns_not_found`.
- **R5.** Neither info call MUST send any `X-Bz-Server-Side-Encryption-*` header; the response
  `serverSideEncryption` MUST be parsed into mode, algorithm and `customerKeyMd5` only, and a server error
  for an SSE-C file MUST be surfaced classified. — Verify: `info_sends_no_sse_headers` and
  `sse_c_file_metadata_has_md5_only`.
- **R6.** A `customerKey` value present in a response MUST be dropped and never appear in `Debug`,
  `Display`, errors or tracing. — Verify: `sse_c_key_canary` seeds a marker in a fixture's
  `serverSideEncryption` and asserts zero occurrences.
- **R7.** Custom file info MUST be returned as a string map exactly as delivered, and encryption/retention/legal-hold
  fields MUST be optional, with the `isClientAuthorizedToRead` envelope preserved. — Verify: `file_info_roundtrip_and_optional_fields`.
- **R8.** No request for the body MUST be made: the mock records only the info call. — Verify:
  `no_body_transfer`.
- **R9.** An expired-token 401 MUST refresh once and retry through the shared gate. — Verify:
  `info_refreshes_once_on_expired_token`.
- **R10.** The returned type MUST be `#[non_exhaustive]` and its futures `Send`. — Verify: compile-time
  `assert_send` test inside `tokio::spawn`.

## Design

`Files::info_by_id(FileId)` posts to `b2_get_file_info` and deserializes into a `#[non_exhaustive]`
`FileInfo` from `core-types`. `Files::info_by_name(BucketId, name)` runs a one-entry `b2_list_file_names`
with `startFileName = name` and `prefix = name`, accepts only an exact-name first entry, and converts that
list entry into the same `FileInfo` (both wire shapes share `GetFileInfoResponse` fields in blazer).
Requests use the authorized session and refresh gate from `foundation/transport-auth`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| No body transferred | R8 |
| Large-file checksum rule | R3 |
| No SSE-C key sent; no key ever retained or logged | R5, R6 |
| Offline unit-testable | all requirements via the `HttpTransport` mock |

## Open questions from the intent

- By-name realization: resolved — an exact-match one-entry list read directly; no second call; source blazer
  `base.GetFileInfoByName`. (R2)
- State type: resolved — extensible enum with a catch-all. (R4)

## Areas of concern

1. Prefix-versus-exact matching in by-name lookup can return the wrong file. Owner: Applied AI. Covered by
   R2's prefix-collision case.
2. Treating `contentSha1: none` as a real checksum breaks integrity checks on large files. Owner: Applied
   AI. Covered by R3.
