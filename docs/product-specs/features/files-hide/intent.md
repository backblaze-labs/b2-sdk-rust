---
type: Intent
title: "Hiding and revealing files"
description: "Create a hide marker so a file name disappears from normal listings while older versions remain, and remove the marker to reveal it."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Hiding and revealing files
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
B2 is versioned: "removing" a file from view means adding a hide marker as the newest version of that name,
not deleting data. Callers who confuse hide with delete either leave data they meant to remove or believe
they destroyed something they only hid. Reversing a hide means removing that newest marker, which must not
touch real uploads. The Go SDK has `Object.Hide` and `Bucket.Reveal`; the Rust SDK needs the same with
clear semantics.

## Proposed outcome
`files().hide(bucket, name)` creates a hide marker through `b2_hide_file` and returns the marker's
metadata. `files().reveal(bucket, name)` removes the newest hide marker for that name when, and only when,
the newest version is a marker; it never deletes an uploaded version.

## Affected users and APIs
- Callers implementing soft-delete or recoverable removal.
- `b2_hide_file` (`/b2api/v4/`, blazer `base.HideFile`); reveal is composed from `b2_list_file_versions` and
  `b2_delete_file_version` on the marker (blazer `b2.Bucket.Reveal`).
- Related siblings: `files-list` (see markers), `files-delete-version` (permanent deletion).

## Constraints
- Hide MUST NOT delete data or alter older versions.
- Reveal MUST NOT remove a non-marker version.
- Object Lock: hiding is a new version and is permitted regardless of retention on older versions.
- Unit-testable offline.

## Open questions
- Reveal on a name whose newest version is an upload: no-op versus error. Resolved in the spec: no-op,
  `Revealed::NotHidden` (blazer `Reveal` returns nil). A name with no versions at all is a not-found error.
- Repeating hide on an already-hidden name returns HTTP 400 `already_hidden`, as observed in [live verification](../../live-verification.md#hide-backfill). See spec R6.
