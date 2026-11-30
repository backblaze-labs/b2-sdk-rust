---
type: Intent
title: "Server-side copy of files and ranges"
description: "Create a new file version from an existing version or byte range inside B2 without moving bytes through the application."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Server-side copy of files and ranges
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Duplicating or renaming an object by downloading and re-uploading costs bandwidth, time and egress, and risks
corruption in transit. B2 can copy inside the service. Callers also need control over metadata (keep the
source's or replace it) and over SSE-C when the source or destination is customer-encrypted. The Go SDK
provides `Bucket.Copy` with `CopyToBucket`, `CopyRange`, `CopyWithMetadata` and the SSE-C copy options
(blazer `b2/copy.go`).

## Proposed outcome
`client.files().copy(source_file_id, dest_bucket, dest_name, opts)` creates a new file via `b2_copy_file` and
returns the new file's metadata. Options select an inclusive byte range, copy or replace metadata, and SSE-C
source and destination keys; the destination bucket is a required argument and is always sent on the wire
(blazer sends `destinationBucketId` even for the receiver bucket because B2 otherwise copies into the source
file's bucket, `b2/copy.go` `Copy`). The same range primitive backs `b2_copy_part` for `large-compose-mixed`;
`b2_copy_part` carries no SSE-C in v1 (blazer reserves the argument but sends none, `base/base.go` `CopyPart`).

## Affected users and APIs
- Users duplicating, renaming-by-copy, or slicing objects.
- `b2_copy_file` and `b2_copy_part`.
- `large-compose-mixed` consumes the copy-part primitive.

## Constraints
- Source and destination buckets must be in the same account.
- A single copy output must be under 5 GB; B2 enforces it and rejects a larger source with the code
  `source_too_large` unless a range selects a smaller part (blazer `b2/copy.go` `Copy` doc); larger outputs
  use compose.
- Metadata is copied by default; replace requires a content type and a complete info map; supplying a content
  type or info with the copy directive is an error.
- SSE-C keys never leak into logs, `Debug` or errors.
- Lost-response retries can create another version; the SDK documents this and does not hide it.
- Offline testable through the transport seam.

## Open questions
All resolved:

- **Pre-check the 5 GB limit when the source size is known?** Decision: no local check; map the service error
  (`b2_code() == "source_too_large"`) to a documented hint. Requirement: spec R9. Source: blazer `Copy` has no
  local size check and relies on the service.
- **Validate the destination name, range and replacement-info size locally?** Decision: name (non-empty UTF-8,
  <= 1,024 bytes) and range syntax locally; info-size limits are left to the service. Requirement: spec R2, R3,
  R5. Source: blazer `Copy` validates none of these (name and range are recommendations; for info size blazer
  `ComposeWithAttrs` states "The server enforces file-info size limits").
- **How does SSE-C re-keying treat the key ID?** Decision: as blazer does, with one extra `b2_get_file_info`
  when a destination key is given with the copy directive; see spec R6. Source: blazer `b2/copy.go`
  `prepareCopySSECMetadata`, `docs/b2-contracts.md` "SSE-C keys and identity". The live check is an
  `#[ignore]`d test, not a blocker for building.
