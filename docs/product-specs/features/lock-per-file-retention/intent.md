---
type: Intent
title: "Per-file retention (Object Lock)"
description: "Set, extend and (for governance) remove retention on one file version with b2_update_file_retention."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Per-file retention (Object Lock)
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Applications that must keep a file immutable for a period (records retention, ransomware protection) need
to apply a retention mode and a retain-until time to an individual file version. The Go SDK exposes this as
`Object.UpdateFileRetention` and `b2.FileRetention` with governance and compliance modes; the Rust SDK has
no equivalent, and a hand-rolled call easily gets the mode strings, the millisecond timestamp or the
compliance rules wrong.

## Proposed outcome
A typed `FileRetention { mode, retain_until }` and a `files().update_retention(file_id, name, retention)`
call over `b2_update_file_retention` that validates inputs locally, returns the retention B2 stored, and
surfaces the service's refusal (no Object Lock on the bucket, compliance shortening) as a classified error.

## Affected users and APIs
- Callers that retain records or protect backups with Object Lock.
- `b2_update_file_retention` (`fileName`, `fileId`, `fileRetention { mode, retainUntilTimestamp }`).
- Retention fields on file-info and listing responses (read side, in `core-types`).

## Constraints
- The bucket must have Object Lock enabled and the key needs the relevant read/write file-retention
  capabilities; B2 remains the authority, with no local capability preflight.
- Compliance retention can never be shortened or removed, by any key or bypass.
- Async (tokio + reqwest), Native API `/b2api/v4/`, no new dependencies.
- Upload-time retention is an upload option owned by `files-upload`; this feature is the update call.

## Open questions
- Whether `RetentionMode` carries an `Unknown(String)` catch-all for forward compatibility. Recommended:
  yes (extensible enum per `core-types`). Resolved in the spec.
