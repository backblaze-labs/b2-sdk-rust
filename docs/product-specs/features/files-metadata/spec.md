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

## What it does
Reads a file's metadata through `b2_get_file_info` by file ID, and by name through a lookup that resolves
the newest version of that name and then reads its info. Returns size, content type, SHA-1 (or its
absence), custom file info, upload timestamp, state (action) and, where reported, encryption and
retention fields. Takes an optional SSE-C key for encrypted files.

## What it does not do
No body download (`files-download-content`, `files-download-by-id`); no metadata mutation; no retention or
legal-hold updates (`lock-per-file-retention`, `lock-legal-hold`); no listing (`files-list`); no
checksum verification (that happens on full downloads); no retry policy (`foundation/errors-retries`).

## Limits & caveats
Large files report `contentSha1: none`; the whole-file checksum, if present, is `large_file_sha1` in the
custom info, and the SDK exposes that distinction rather than a fake SHA-1. For an SSE-C file the
`X-Bz-Server-Side-Encryption-Customer-*` headers (algorithm `AES256`, base64 32-byte key, base64 MD5 of the
key) MUST accompany the request, and a missing or wrong key returns an error rather than partial data.
Mirrors Go `Object.Attrs(ctx, key)`, where the SSE-C key is an argument, and `GetFileInfoByName`, which has
no key parameter, so by-name reads of SSE-C files go through the keyed path. A by-name lookup names the
newest version only; a hide marker is reported as state `hide`, not as not-found. `LastModified` maps from
millisecond timestamps. An unfinished large file reports state `start`. Custom info names and values are
percent-decoded from the `fileInfo` map as delivered. See `enc-sse-c` for key handling.

## Requirements

- **R1.** `info_by_id` MUST send `b2_get_file_info` with `fileId` and parse `fileName`, `contentLength`,
  `contentType`, `contentSha1`, `fileInfo`, `uploadTimestamp` and `action`. — Verify:
  `info_by_id_parses_v4_fixture` using a verbatim fixture.
- **R2.** `info_by_name` MUST resolve the newest version of the exact name (not a prefix match) and
  return its metadata; a missing name MUST return a classified not-found error. — Verify:
  `info_by_name_exact_match_and_not_found` including a name that is a prefix of another.
- **R3.** A large file's `contentSha1: "none"` MUST be modeled as absent, and `large_file_sha1` from
  custom info MUST be exposed separately. — Verify: `large_file_sha1_distinct_from_content_sha1`.
- **R4.** The state MUST be an extensible enum (`start`, `upload`, `hide`, `folder`, plus a catch-all that
  preserves the raw string). — Verify: `state_enum_preserves_unknown`.
- **R5.** With an SSE-C key, the request MUST carry the three SSE-C headers (algorithm `AES256`, base64
  key, base64 MD5 of the key), marked sensitive; without a key on an SSE-C file the server error MUST be
  surfaced as a classified error. — Verify: `sse_c_headers_present_and_redacted` and
  `sse_c_missing_key_error`.
- **R6.** The SSE-C key MUST never appear in `Debug`, `Display`, errors or tracing. — Verify:
  `sse_c_key_canary` asserts zero occurrences of a seeded marker.
- **R7.** Custom file info MUST be returned as a string map exactly as delivered, and encryption/retention
  fields MUST be optional. — Verify: `file_info_roundtrip_and_optional_fields`.
- **R8.** No request for the body MUST be made: the mock records only the info call. — Verify:
  `no_body_transfer`.
- **R9.** An expired-token 401 MUST refresh once and retry through the shared gate. — Verify:
  `info_refreshes_once_on_expired_token`.
- **R10.** The returned type MUST be `#[non_exhaustive]` and its futures `Send`. — Verify: compile-time
  `assert_send` test inside `tokio::spawn`.

## Design

`Files::info_by_id(FileId, InfoOptions)` posts to `b2_get_file_info` and deserializes into a
`#[non_exhaustive]` `FileInfo` from `core-types`. `Files::info_by_name(BucketId, name, InfoOptions)` runs a
one-entry `b2_list_file_names` with `startFileName = name` and `prefix = name`, accepts only an
exact-name first entry, and then reads info by the resolved ID, so SSE-C and encryption fields come from one
code path. `InfoOptions` carries the optional `SseCKey`, a redacting type from `enc-sse-c`. Requests use the
authorized session and refresh gate from `foundation/transport-auth`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| No body transferred | R8 |
| Large-file checksum rule | R3 |
| SSE-C key needed and never logged | R5, R6 |
| Offline unit-testable | all requirements via the `HttpTransport` mock |

## Open questions from the intent

- By-name realization: resolved — an exact-match one-entry list, then info by ID. (R2)
- State type: resolved — extensible enum with a catch-all. (R4)

## Areas of concern

1. Prefix-versus-exact matching in by-name lookup can return the wrong file. Owner: Applied AI. Covered by
   R2's prefix-collision case.
2. Treating `contentSha1: none` as a real checksum breaks integrity checks on large files. Owner: Applied
   AI. Covered by R3.
