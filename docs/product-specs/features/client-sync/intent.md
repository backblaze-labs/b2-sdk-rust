---
type: Intent
title: "Sync a local directory to a bucket prefix"
description: "One-way push of a local directory tree into a bucket prefix, uploading only what changed."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Sync a local directory to a bucket prefix
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Backups, static-site publishing and data-pipeline hand-offs repeatedly copy a directory into B2. Callers
hand-roll the walk, the comparison and the upload loop, and get edge cases wrong (what counts as changed,
symlinks, partial failures). The Go SDK ships `b2/sync` for this; the Rust SDK has no equivalent.

## Proposed outcome
A `sync` function that walks a local root, compares each file with the object under a destination prefix using a
selectable mode (mod-time, size, SHA-1 or none), uploads the files that differ, skips the rest, and returns a
result listing uploaded, skipped and failed paths. A dry run reports the plan without writing.

## Affected users and APIs
- Applications and tools that publish or back up a directory.
- Composes `files-list` and `files-upload` (and `large-multipart` above the threshold); no new B2 endpoint.

## Constraints
Parity target: blazer `b2/sync/sync.go` (`Sync`, `CompareMode`, `shouldTransfer`, `Result`), `b2/sync/open_*.go`
(platform guard) and `docs/b2-contracts.md` ("File info written by SDKs").
- Build is deferred; the spec is written now so the API is designed with the rest of the client.
- One-way only: the local file replaces the destination when the comparison says it differs, even if the
  destination is newer. There is no skip-newer or replace-newer mode. Cloud-only files are never deleted.
- No resume of interrupted multipart uploads (blazer resumes only if the client's default writer options enable it).
- Failures are reported per file; a failure is never reported as a skip.
- Does not follow symlinks below the root (a symlinked root is resolved and followed).
- Supported on Linux, macOS and Windows; any other target returns an `Unsupported` error before touching the
  filesystem or the network.

## Open questions
All resolved (decision, then source):
- Default comparison mode: mod-time at millisecond resolution; equal millisecond times are "same" even if sizes
  differ. Source: blazer `b2/sync/sync.go` `CompareModTime` ("default"), `shouldTransfer` (`UnixMilli` equality).
- Opt-in delete in a later version: out of scope for this feature and not planned here. Source: blazer `Sync`
  package doc ("does not delete cloud-only files").
- Whether a sync option may be given twice: a different second value for the comparison mode or the concurrency is
  a configuration error, as in blazer (`WithCompare`, `WithConcurrency`: "conflicting ... options").
