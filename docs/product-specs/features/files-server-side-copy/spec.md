---
type: Spec
title: "Server-side copy of files and ranges"
description: "Numbered requirements and design for b2_copy_file and b2_copy_part: range, metadata directive and SSE-C re-keying."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-server-side-copy/intent.md
---

# Spec: Server-side copy of files and ranges
From: [intent](intent.md) (Felipe Fumero). Status: ready for review.
Covers capability: `files.server_side_copy`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: default copy kept source bytes and metadata, explicit replacement
handled new and empty metadata, and an inclusive range copied the exact first byte. The isolated
copy-part wire case remains offline coverage.
[Demo evidence](../../live-verification.md#encryption-and-copy).

## What it does
Copies a source file version (optionally an inclusive byte range) to a new file name in a chosen destination
bucket of the same account, through `b2_copy_file`. Metadata is copied from the source by default or replaced
from caller values. SSE-C source keys and destination re-keying are supported. It also exposes the
`b2_copy_part` primitive used to fill a large-file part.

## What it does not do
No copy across accounts, no copy of outputs of 5 GB or more (use `large-compose-mixed`), no per-copy Object
Lock parameters, no SSE-C on `b2_copy_part`, no automatic deduplication of lost-response retries, no listing or
lookup of sources.

## Limits & caveats
Single-copy output is under 5 GB; B2 enforces it with `source_too_large` and the SDK maps the error. A lost
response followed by a retry can leave an additional version. When metadata is replaced the caller supplies the
content type and the complete info map; unspecified keys are not merged. Supplying a content type or info with
the copy directive is rejected locally (blazer [b2/copy.go](https://github.com/Backblaze/blazer/blob/main/b2/copy.go) `validate`). When a destination SSE-C key is given
(with `COPY` metadata) the SDK first reads the source's metadata and switches to `REPLACE` unless the source's
`sse_c_key_id` already equals the destination's key ID; the destination key ID replaces the source ID, or the ID
is removed when the destination key has none.

Sources: blazer [b2/copy.go](https://github.com/Backblaze/blazer/blob/main/b2/copy.go) (`Copy`, `CopyWithMetadata`, `validate`, `prepareCopySSECMetadata`,
`copyInfoWithSSECKeyID`), [base/base.go](https://github.com/Backblaze/blazer/blob/main/base/base.go) (`CopyFileWithSSEC`, `CopyPart`), [internal/b2types/b2types.go](https://github.com/Backblaze/blazer/blob/main/internal/b2types/b2types.go)
(`CopyFileRequest`, `CopyPartRequest`, `ServerSideEncryption`), `docs/b2-contracts.md` "SSE-C keys and
identity"; Go SDK usage guide, "Copy files server-side"; the SSE-C wire rules in the fact sheet.

## Requirements

- **R1.** `copy` MUST call `b2_copy_file` with JSON `sourceFileId`, `fileName` and `destinationBucketId`, always
  sending the destination bucket ID (B2 would otherwise copy into the source file's bucket); a null or empty
  destination bucket MUST be rejected with `InvalidConfig` before any request. — Verify:
  `copy_always_sends_destination_bucket` and `copy_empty_destination_rejected`.
- **R2.** The destination file name MUST be validated as non-empty UTF-8 and at most 1,024 bytes; an invalid
  name MUST be rejected locally. (Recommendation: blazer sends the name unchecked and lets B2 reject; the
  limit comes from the fact-sheet file-name rule.) — Verify: `copy_name_validation`.
- **R3.** A range option MUST send `range` as `bytes=a-b` (inclusive) from a typed byte range; a range with
  `a > b` or an unparsable value MUST be rejected locally. (Recommendation for `copy_file`: blazer validates the
  range only in Compose via `parseComposeRange`, and sends `CopyRange` as given.) — Verify:
  `copy_range_inclusive_and_malformed`.
- **R4.** The default `metadataDirective` MUST be `COPY` and send neither `contentType` nor `fileInfo`;
  supplying a content type or info with `COPY` MUST be rejected with `InvalidConfig` before any request.
  `Replace` MUST send `metadataDirective: REPLACE`, `contentType` (required, non-empty) and `fileInfo` (the
  complete map, `{}` when empty), and MUST reject replace without a content type. An unknown directive is
  `InvalidConfig`. — Verify: `copy_metadata_directive_copy_vs_replace`, `copy_with_copy_and_info_rejected`,
  `replace_requires_content_type`, `replace_empty_info_sends_empty_object`.
- **R5.** Replacement info is sent as given; name plus all info limits (7,000 bytes, 2,048 with SSE-C or Object
  Lock) are enforced by the service, not locally, and its 400 is surfaced as `ErrorKind::Api` (blazer sets no
  local limit; `ComposeWithAttrs` doc: "The server enforces file-info size limits"). — Verify:
  `replace_info_oversize_surfaces_server_error`.
- **R6.** For an SSE-C source the SDK MUST send `sourceServerSideEncryption` as the JSON object
  `{ "mode": "SSE-C", "algorithm": "AES256", "customerKey": <base64 key>, "customerKeyMd5": <base64 key MD5> }`;
  an SSE-C destination key MUST be sent the same way as `destinationServerSideEncryption`. Keys MUST be exactly
  32 bytes (enforced by the `SseCKey` constructor; a nil or zero-value key is an error, not "no option"). When
  a destination SSE-C key is supplied: with `Replace`, the info sent MUST have `sse_c_key_id` set to the
  destination key ID. Reject an explicit replacement ID if the destination key has none. With `COPY`, the SDK MUST call `b2_get_file_info` for the
  source, keep `COPY` only if the source `sse_c_key_id` already equals the destination ID, and otherwise MUST
  switch to `REPLACE` with the source content type (an empty source content type is an error) and the source
  info with `sse_c_key_id` swapped or removed (blazer `prepareCopySSECMetadata`, `copyInfoWithSSECKeyID`).
  When a source SSE-C key has an ID but no destination key is supplied, use the same source-info lookup and
  REPLACE path to remove the stale ID; this follows b2sdk rather than blazer's early return. Match the
  `sse_c_key_id` metadata field name case-insensitively, but compare its opaque ID values exactly;
  remove all differently cased source entries before inserting the new ID,
  and reject a conflicting caller-supplied ID on REPLACE, as the upload path does. —
  Verify: `copy_source_only_key_removes_id`, `copy_rekey_key_id_case_insensitive`, `copy_sse_c_source_and_rekey_bodies`, `copy_sse_c_wrong_key_length`,
  `copy_rekey_swaps_key_id_via_replace`, `copy_rekey_same_id_keeps_copy`,
  `copy_rekey_empty_source_content_type_errors`; plus one `#[ignore]`d live test of re-key against a real
  account (not a build blocker).
- **R7.** SSE-C keys and their MD5 MUST use the redacting wrapper and MUST NOT appear in `Debug`, `Display`,
  errors or tracing, including request-body logging. — Verify: `copy_sse_c_canary_not_leaked` asserting
  substring count 0.
- **R8.** `b2_copy_part` MUST be exposed as a primitive taking `sourceFileId`, `largeFileId`, `partNumber` and
  an optional inclusive range, with optional source and destination SSE-C keys, returning the part's `fileId`, `partNumber`,
  `contentLength` and `contentSha1`; part numbers outside 1..=10,000 MUST be rejected locally (recommendation:
  blazer does not check), and a response with a different `fileId` or `partNumber`, a non-positive or
  over-5,000,000,000 `contentLength`, or an empty `contentSha1` MUST be an error (blazer [base/base.go](https://github.com/Backblaze/blazer/blob/main/base/base.go)
  `CopyPart`). — Verify: `copy_part_body_and_part_number_bounds` and `copy_part_inconsistent_response_errors`.
- **R9.** A service error with `b2_code() == "source_too_large"` MUST surface as `ErrorKind::Api` whose message
  is extended with a pointer to `large-compose-mixed` and the note that a range can select a smaller part; no
  local pre-check exists (blazer `Copy` doc). — Verify: `copy_too_large_maps_to_typed_error`.
- **R10.** A 401 `expired_auth_token` MUST refresh once; a 404 source MUST surface as `ErrorKind::Api` with
  `status() == 404`; the copy MUST be retried only on retryable codes as an ordinary API call (5 tries), and
  the docs MUST state that retried copies can leave another version. — Verify:
  `copy_refreshes_once_on_401`, `copy_source_404_not_found`, `copy_retry_only_retryable`.

## Design

`copy_file` takes `CopyOptions` (`range`, metadata directive, source and destination `SseCustomerKey`).
`copy_part` takes a distinct `CopyPartOptions` with a range and optional source and destination SSE-C keys. Part copies do not set file metadata.
The SSE-C types and body derivation live with `enc-sse-c`. The metadata directive is an enum with `Copy` and
`Replace { content_type, info }`, so replace without a content type is unrepresentable at the call site and
validated at the boundary for deserialized input; `Copy` carries no content type or info. The re-key path is a
pure function `prepare_rekey(source_info, dest_key_id) -> (directive, content_type, info)` tested without I/O.
Responses deserialize into the `core-types` file model. Retries use `foundation/errors-retries`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Same account, output under 5 GB | documented; R9 maps the service error |
| Copy or replace metadata | R4, R5 |
| SSE-C no leaks | R6, R7 |
| Lost-response retries documented | R10 |
| Offline testable | all Verify items via the mock transport |

## Open questions from the intent

All resolved (see the intent for sources):

- 5 GB pre-check: none locally; `source_too_large` mapped with a hint. (R9)
- Local validation scope: name and range locally; info size by the service. (R2, R3, R5)
- SSE-C re-key key-ID handling: as blazer, with one source `b2_get_file_info`. (R6)

## Areas of concern

1. Replace-metadata semantics are easy to misuse (omitted info keys are dropped, not merged). Owner: Applied AI.
   Covered by R4.
2. SSE-C re-keying is not exercised against a live account in the offline suite. Owner: Applied AI / QA.
   Covered by R6 (offline body tests plus the `#[ignore]`d live test).
3. The extra `b2_get_file_info` on a re-key copy adds a call and a possible race with a changing source. Owner:
   Applied AI. Covered by R6.
