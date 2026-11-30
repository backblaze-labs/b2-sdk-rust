---
type: Intent
title: "Listing file names and versions"
description: "Lazy, paginated listing of visible files and of all versions in a bucket, with prefix and delimiter support."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Listing file names and versions
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Buckets hold millions of files, and B2 returns them in pages with a cursor. Callers who hand-roll the loop
commonly stop when a page comes back short, but B2 can return a page shorter than the requested size while
more results remain (for example when hide markers or filtering consume slots), so the listing silently
truncates. They also have to choose between two endpoints: `b2_list_file_names` (the current visible
version of each name) and `b2_list_file_versions` (every version including hide markers). The Go SDK
hides this behind an iterator; the Rust SDK needs a lazy equivalent that does not buffer a whole bucket.

## Proposed outcome
`files().list_names(bucket, options)` and `files().list_versions(bucket, options)` return lazy `Stream`s of
file entries. Each follows the server cursor and terminates only when the cursor is null. Options cover
prefix, delimiter and page size (default 1,000).

## Affected users and APIs
- Anyone enumerating a bucket: inventory, cleanup, sync, audit.
- `b2_list_file_names`, `b2_list_file_versions` under `/b2api/v4/` (blazer `base/base.go` `ListFileNames`,
  `ListFileVersions`).
- Consumers inside the SDK: `client-sync`, and the prefix-cleanup flows over `files-delete-version`.

## Constraints
- Constant memory: pages are fetched on demand, not collected.
- Termination is decided by a null cursor only, never by page length.
- Default page size 1,000 (Core SDKs §9; blazer's own default is 100); the SDK clamps to 10,000 (blazer
  `b2/iterator.go`); B2 caps `maxFileCount` itself.
- Delimiter results include virtual folder entries that are not stored files.
- Unit-testable offline.

## Open questions
- Whether entries are one enum (file, folder, hide marker) or separate types. Resolved in the spec: one
  `FileEntry` enum (file, hide marker, started, folder, unknown).
- Behavior when a stream is dropped mid-page. Resolved in the spec: dropping stops requests; no server state.
