---
type: Intent
title: "Deleting a file version"
description: "Permanently delete one version of a file, with an explicit governance-bypass option and no bypass for compliance retention."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Deleting a file version
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Permanent removal in B2 is per version: `b2_delete_file_version` takes a file name and file ID and
destroys exactly that version. Under Object Lock a governance-retained version refuses deletion unless the
caller asks for a bypass and the key holds the `bypassGovernance` capability (blazer `docs/delete-options.md`:
live B2 returned `401/access_denied` without the bypass and succeeded with it), while compliance retention
cannot be bypassed and legal hold is documented by B2 as not bypassable (compliance enforcement is
both verified live in the Rust demo, with HTTP 401 `access_denied` even with bypass). Callers need a single delete that makes the intent explicit and
surfaces the lock refusal clearly. The Go SDK has `Object.Delete` with `b2.BypassGovernance()`.

## Proposed outcome
`files().delete_version(file_id, file_name, options)` deletes one version and returns the deleted
`fileId` and `fileName`. `options` carries an opt-in `bypass_governance` flag, off by default. A lock
refusal is returned as a distinct, classified error.

## Affected users and APIs
- Callers doing permanent cleanup or retention-aware deletion.
- `b2_delete_file_version` under `/b2api/v4/` (blazer `base.File.DeleteFileVersion`).
- Siblings: `files-hide` (non-destructive removal), `files-list` (enumerate versions), and
  `lock-bypass-governance` (the bypass capability and its rules).

## Constraints
- Deletion is permanent and per version; there is no undo.
- Bypass is never implicit; it is an explicit flag, off by default.
- Compliance retention and legal hold are never bypassable, whatever the flag.
- No bulk or delete-all helper in this release.
- Unit-testable offline.

## Open questions
- Whether to accept a typed file handle or a name plus ID pair. Resolved in the spec: a non-empty name plus
  `FileId` pair (blazer sends both, `b2types.DeleteFileVersionRequest`).
- Whether deleting an already-deleted version is success or error. Resolved in the spec: classified
  not-found error, verified in the live version-delete checks.
