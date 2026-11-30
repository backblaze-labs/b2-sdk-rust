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
provides `Bucket.Copy` with `CopyToBucket`, `CopyRange`, `CopyWithMetadata` and the SSE-C copy options.

## Proposed outcome
`client.files().copy(source_file_id, dest_bucket, dest_name, opts)` creates a new file via `b2_copy_file` and
returns the new file's metadata. Options select the destination bucket, an inclusive byte range, copy or
replace metadata, and SSE-C source and destination keys. The same range and SSE-C primitives back
`b2_copy_part` for `large-compose-mixed`.

## Affected users and APIs
- Users duplicating, renaming-by-copy, or slicing objects.
- `b2_copy_file` and `b2_copy_part`.
- `large-compose-mixed` consumes the copy-part primitive.

## Constraints
- Source and destination buckets must be in the same account.
- A single copy output must be under 5 GB (service-enforced); larger outputs use compose.
- Metadata is copied by default; replace requires a content type and a complete info map.
- SSE-C keys never leak into logs, `Debug` or errors.
- Lost-response retries can create another version; the SDK documents this and does not hide it.
- Offline testable through the transport seam.

## Open questions
- Whether to pre-check the 5 GB limit when the source size is known. Recommended: no hard local check, only a
  documented caveat and a typed mapping of the service error. Resolved in the spec.
