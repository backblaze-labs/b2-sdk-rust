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
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `files.server_side_copy`.

## What it does
Copies a source file version (optionally an inclusive byte range) to a new file name, in the receiver's bucket
or a chosen destination bucket of the same account, through `b2_copy_file`. Metadata is copied from the source
by default or replaced from caller values. SSE-C source keys and destination re-keying are supported. It also
exposes the `b2_copy_part` primitive used to fill a large-file part.

## What it does not do
No copy across accounts, no copy of outputs of 5 GB or more (use `large-compose-mixed`), no per-copy Object
Lock parameters, no automatic deduplication of lost-response retries, no listing or lookup of sources.

## Limits & caveats
Single-copy output is under 5 GB; B2 enforces it and the SDK maps the error. A lost response followed by a
retry can leave an additional version. When metadata is replaced the caller supplies the content type and the
complete info map; unspecified keys are not merged. For an SSE-C source with a re-key, the destination
caller-supplied key ID replaces the source ID in metadata, or is removed when the destination key has no ID.
The SSE-C re-key path is reference-only in the Go draft; here it is specified and must be verified against
a live account before release.

Sources: Go SDK usage guide, "Copy files server-side"; the SSE-C wire rules in the fact sheet.

## Requirements

- **R1.** `copy` MUST call `b2_copy_file` with `sourceFileId`, `fileName` and `destinationBucketId`, where the
  destination defaults to the receiver bucket and an explicit destination bucket overrides it; passing a
  null/empty destination bucket explicitly MUST be rejected with `InvalidConfig`. — Verify:
  `copy_default_and_explicit_destination` and `copy_empty_destination_rejected`.
- **R2.** The destination file name MUST be validated as UTF-8 and at most 1,024 bytes; an invalid name MUST be
  rejected locally. — Verify: `copy_name_validation`.
- **R3.** A range option MUST send `range` as `bytes=a-b` (inclusive); malformed ranges MUST be rejected
  locally. — Verify: `copy_range_inclusive_and_malformed`.
- **R4.** The default `metadataDirective` MUST be `COPY` and send no content type or info; `ReplaceMetadata`
  MUST send `REPLACE` with a required content type and the complete info map, and MUST reject replace without a
  content type. — Verify: `copy_metadata_directive_copy_vs_replace` and `replace_requires_content_type`.
- **R5.** Replacement info keys and values MUST be bounded: name plus all info at most 7,000 bytes (2,048 for
  SSE-C or Object Lock). — Verify: `replace_info_size_limits`.
- **R6.** For an SSE-C source, the SDK MUST send `sourceServerSideEncryption` (algorithm AES256, base64 key,
  base64 key MD5); to re-key, it MUST also send `destinationServerSideEncryption`. Keys MUST be 32 bytes and
  validated locally. — Verify: `copy_sse_c_source_and_rekey_bodies` and `copy_sse_c_wrong_key_length`.
- **R7.** SSE-C keys MUST use the redacting wrapper and MUST NOT appear in `Debug`, `Display`, errors or
  tracing. — Verify: `copy_sse_c_canary_not_leaked` asserting substring count 0.
- **R8.** `b2_copy_part` MUST be exposed as a primitive taking `sourceFileId`, `largeFileId`, `partNumber` and
  an optional inclusive range, returning the part SHA-1; part numbers outside 1..=10,000 MUST be rejected. —
  Verify: `copy_part_body_and_part_number_bounds`.
- **R9.** A service error for an output of 5 GB or more MUST map to a typed error whose message points to
  `large-compose-mixed`; no local pre-check is required. — Verify: `copy_too_large_maps_to_typed_error`.
- **R10.** A 401 `expired_auth_token` MUST refresh once; a 404 source MUST map to `NotFound`; the copy MUST
  retry only on retryable codes, and the docs MUST state that retried copies can leave another version. —
  Verify: `copy_refreshes_once_on_401`, `copy_source_404_not_found`, `copy_retry_only_retryable`.

## Design

`copy_file` and `copy_part` are two request builders over one `CopyOptions` struct (`range`, metadata
directive, source and destination `SseCKey`). The SSE-C types and header/body derivation live with `enc-sse-c`.
The metadata directive is an enum with `Copy` and `Replace { content_type, info }`, so the invalid combination
(replace without a content type) is unrepresentable at the call site and validated at the boundary for
deserialized input. Responses deserialize into the `core-types` file model. Retries use
`foundation/errors-retries`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Same account, output under 5 GB | documented; R9 maps the service error |
| Copy or replace metadata | R4, R5 |
| SSE-C no leaks | R6, R7 |
| Lost-response retries documented | R10 |
| Offline testable | all Verify items via the mock transport |

## Open questions from the intent

- 5 GB pre-check: resolved — no local check, typed mapping only. (R9)

## Areas of concern

1. Replace-metadata semantics are easy to misuse (omitted info keys are dropped, not merged). Owner: Applied AI.
   Covered by R4.
2. SSE-C re-keying is untested against a live account in this draft. Owner: Applied AI / QA; a live check is a
   release gate.
