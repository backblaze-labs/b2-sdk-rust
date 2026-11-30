---
type: Spec
title: "Sync a local directory to a bucket prefix"
description: "Numbered requirements and design for the one-way local-directory push to a bucket prefix."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/client-sync/intent.md
---

# Spec: Sync a local directory to a bucket prefix
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `client.sync`.

## What it does
Walks a local directory, lists the destination prefix, and uploads each file that differs under the chosen
comparison mode. Returns a `SyncResult` with `uploaded`, `skipped` and `failed` entries plus an aggregate
error. A dry run does the listing and any hashing but performs no uploads.

## What it does not do
No remote delete: cloud-only objects are left alone. No resume of interrupted multipart uploads (an interrupted
file is re-uploaded in full next run). No two-way or newer-wins merge. No symlink traversal below the root. No
rename detection.

## Limits & caveats
**Deferred build:** this spec is complete, but implementation is scheduled after the core client capabilities.
One-way and destructive for the destination object: the local file replaces the remote one even when the remote is
newer. Default comparison is mod-time at millisecond resolution; size compares length only; SHA-1 hashes local
files (a dry run still hashes) and a missing destination checksum forces an upload; `None` skips any existing
name. Large files use the multipart path and the SHA-1 compare reads `large_file_sha1` from file info. Check both
`failed` and the returned error; a failure is not a skip. Supported on Linux, macOS and Windows; other targets
return an `Unsupported` error. Conflicting option combinations return `InvalidConfig`.

## Requirements

- **R1.** `sync(client, bucket, prefix, root, options)` MUST upload local files whose destination object is
  missing or differs under the chosen mode, and return their names in `uploaded`. — Verify:
  `sync_uploads_new_and_changed_files` (simulator: 3 files, 1 existing identical).
- **R2.** Compare modes MUST behave as follows: `ModTime` (default, ms resolution), `Size`, `Sha1` (missing
  destination checksum → upload), `None` (skip any existing name). — Verify: `compare_modes_table_test`
  (one case per mode, including mtime equal at ms but different at ns → skip).
- **R3.** Files for which the comparison says "same" MUST be returned in `skipped` and not uploaded. —
  Verify: `identical_files_are_skipped_with_no_upload_calls`.
- **R4.** The SDK MUST NOT delete or modify any object under the prefix that has no local counterpart. —
  Verify: `cloud_only_objects_untouched` (asserts zero delete/hide calls).
- **R5.** `dry_run` MUST report the planned uploads and skips and issue no upload or write calls. — Verify:
  `dry_run_makes_no_write_calls`.
- **R6.** A per-file failure MUST appear in `failed` with its error, MUST NOT stop other files unless
  cancelled, and the returned aggregate error MUST be non-nil when `failed` is non-empty. — Verify:
  `failure_is_reported_in_failed_and_aggregate_error`.
- **R7.** Local newer-vs-remote-newer MUST NOT matter: a differing file is overwritten. — Verify:
  `remote_newer_is_still_overwritten_when_compare_says_differs`.
- **R8.** A symlinked root MUST be followed; symlinks below the root MUST NOT be followed or uploaded. —
  Verify: `symlink_root_followed_inner_symlinks_ignored`.
- **R9.** Remote names MUST be `prefix + relative path` with `/` separators on every platform, validated against
  the 1,024-byte name limit. — Verify: `windows_style_paths_map_to_slash_keys` and `overlong_name_is_failed_not_truncated`.
- **R10.** Concurrency MUST be bounded by `concurrency` (default 4); conflicting concurrency or compare options
  in one call MUST return `InvalidConfig`. — Verify: `concurrency_bounded_and_conflicting_options_rejected`.

## Design

`sync` is a composition layer in `src/sync/` over the public `files()` listing and upload APIs; it adds no wire
types. Phase 1 lists the destination prefix lazily into a name-keyed map (using `files-list` cursor semantics).
Phase 2 walks the root with `walkdir` (no symlink follow below the root) and, per file, decides upload or skip via
a `Comparator` enum. Uploads run through a `tokio::sync::Semaphore` of `concurrency` permits; files above the
part-size threshold take the multipart path. Results are collected in a `SyncResult`; the aggregate error is a
`SyncError` wrapping the failed entries. The module is `cfg`-gated to supported platforms.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| One-way, local overwrites differing remote | R1, R7 |
| Never deletes cloud-only files | R4 |
| No multipart resume | Limits & caveats (no `list_parts` use) |
| Failures never reported as skips | R6 |
| No symlinks below the root | R8 |
| Dry run does not write | R5 |

## Open questions from the intent

- Default comparison mode: resolved — mod-time at millisecond resolution. (R2)
- Opt-in delete: resolved — out of scope for this feature. (R4)

## Areas of concern

1. Overwriting a newer remote object is destructive by design; the docs and the dry run are the safeguard. Owner:
   Applied AI. Covered by R5 and R7.
2. Deferred build: the API shape must stay compatible with `files-upload` and `large-resume` as they land. Owner:
   Applied AI; revisit before implementation.
