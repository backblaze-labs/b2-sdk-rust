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
From: `docs/product-specs/features/client-sync/intent.md` (Felipe Fumero). Status: ready for review.
Covers capability: `client.sync`.
Parity target: blazer [sync](https://github.com/backblaze/blazer/blob/master/b2/sync/sync.go) (`Sync`, `CompareMode`, `shouldTransfer`, `Result`, `uploadFile`, `openWalkedFile`), its [platform guard](https://github.com/backblaze/blazer/blob/master/b2/sync/open_other.go), [Unix](https://github.com/backblaze/blazer/blob/master/b2/sync/open_unix.go) and [Windows](https://github.com/backblaze/blazer/blob/master/b2/sync/open_windows.go) open implementations, [writer](https://github.com/backblaze/blazer/blob/master/b2/writer.go) (`src_last_modified_millis`, `large_file_sha1`) and [B2 client](https://github.com/backblaze/blazer/blob/master/b2/b2.go) (`Attrs` parsing). Items marked "recommendation"
have no blazer counterpart.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Unverified live. The recorded demo covers this capability in simulator mode.
[Demo evidence](../../live-verification.md#client-behavior-and-inbound-webhooks).

## What it does
Walks a local directory, lists the destination prefix, and uploads each file that differs under the chosen
comparison mode. Returns a `SyncResult` with `uploaded`, `skipped` and `failed` entries, the bytes uploaded, plus an
aggregate error when any file failed. A dry run does the listing and any hashing but performs no uploads.

## What it does not do
No remote delete: cloud-only objects are left alone. No resume of interrupted multipart uploads (an interrupted
file is re-uploaded in full next run). No two-way, skip-newer or replace-newer merge. No symlink traversal below the
root. No rename detection. Directories, symlinks below the root and other non-regular files (FIFOs, devices) are
not uploaded.

## Limits & caveats
One-way and destructive for the destination object: the local file replaces the remote one even when the remote is
newer. Default comparison is mod-time at millisecond resolution (compares the local mtime with the object's
`src_last_modified_millis`; a destination without that field counts as different); size compares length only;
SHA-1 hashes local files (a dry run still hashes) and a missing or `none` destination checksum forces an upload;
`None` skips any existing name. Uploads record the local mtime as `src_last_modified_millis` so the next run can
skip; SHA-1 mode also records the checksum, and large files carry it as `large_file_sha1` file info. A destination
object whose `src_last_modified_millis` is not a number fails only that file. A non-empty prefix gets a trailing
`/` added if missing. Check both `failed` and the returned error; a failure is not a skip. Supported on Linux,
macOS and Windows; other targets return an `Unsupported` error before any filesystem or network access. A cancelled
call returns the partial result and the cancellation error, with cancelled files not listed in `failed`.
Cancellation waits for active walks and hashes to stop; a filesystem call already in progress must return first.
If an in-flight upload is aborted, a multipart start response is lost, or cleanup fails, the error reports that the remote outcome may be unknown.
Conflicting option values return `InvalidConfig`.

## Requirements

- **R1.** `sync(client, bucket, prefix, root, options)` MUST upload local regular files whose destination object is
  missing or differs under the chosen mode, and return their names (relative paths) in `uploaded`, sorted, plus the
  total `bytes_uploaded` (0 in a dry run). — Verify: `sync_uploads_new_and_changed_files` (simulator: 3 files, 1
  existing identical).
- **R2.** Compare modes MUST behave as follows: `ModTime` (default): upload unless local mtime and the destination
  `src_last_modified_millis` are equal in whole milliseconds (a missing value differs); `Size`: upload when the
  lengths differ; `Sha1`: upload when the destination checksum is absent, `none`, unverified, or differs from the local
  SHA-1; `None`: skip any existing name. A destination with no object is always uploaded. An upload MUST write the
  local mtime as `src_last_modified_millis` (ms), and in `Sha1` mode the local SHA-1. — Verify:
  `compare_modes_table_test`, `modification_times_compare_at_millisecond_resolution`, and
  `large_file_checksum_from_listing_skips_matching_source`.
- **R3.** Files for which the comparison says "same" MUST be returned in `skipped` and not uploaded. — Verify:
  `sync_uploads_new_files_then_skips_identical_without_deleting_cloud_only`.
- **R4.** The SDK MUST NOT delete or modify any object under the prefix that has no local counterpart. — Verify:
  `sync_uploads_new_files_then_skips_identical_without_deleting_cloud_only` (asserts zero delete/hide calls).
- **R5.** `dry_run` MUST report the planned uploads (in `uploaded`) and skips and issue no upload or write calls;
  hashing for `Sha1` still happens and a name over the limit is still a `failed` entry. — Verify:
  `dry_run_makes_no_write_calls_and_reports_planned_files` and `overlong_remote_name_is_failed_without_uploading`.
- **R6.** A per-file failure (read error, name too long, a destination whose attributes cannot be read, a file that
  changed or was replaced by a symlink or FIFO after the walk, a body that differs in length from the walked size or
  whose SHA-1 differs in `Sha1` mode) MUST appear in `failed` with its error, MUST NOT stop other files, and the
  returned aggregate error MUST be non-nil when `failed` is non-empty. A file that fails mid-upload MUST NOT be
  finished (a started large file is cancelled). Cancellation is not a per-file failure. — Verify:
  `individual_upload_failure_does_not_stop_other_files`, `malformed_listed_file_is_isolated_without_blocking_other_uploads`, `skip_checks_source_identity_after_the_walk`, `upload_stream_rejects_path_replacement_after_open`, and `changed_multipart_source_is_cancelled_without_finishing_or_replacing_destination`.
- **R7.** Local newer-vs-remote-newer MUST NOT matter: a differing file is overwritten. — Verify:
  `comparison_modes_and_remote_newer_overwrite`.
- **R8.** A symlinked root MUST be resolved and followed; symlinks below the root MUST NOT be followed or uploaded;
  a root that is not a directory MUST be an error before any B2 request. — Verify:
  `symlink_root_is_followed_but_inner_symlinks_are_ignored`, `file_root_is_rejected_before_destination_listing`, and `reopened_files_reject_symlinks_in_every_component_and_fifos`.
- **R9.** Remote names MUST be `prefix + relative path` with `/` separators on every platform (a non-empty prefix
  gets a trailing `/` if it lacks one), and a name over 1,024 bytes MUST be a `failed` entry, never truncated. —
  Verify: `windows_components_map_to_forward_slashes`, `remote_names_join_components_and_enforce_byte_limit`, and `overlong_remote_name_is_failed_without_uploading`.
- **R10.** Concurrency MUST be bounded by `concurrency` (default 4; a value below 1 returns `InvalidConfig`);
  setting the comparison mode or the concurrency twice to different values in one options value MUST return
  `InvalidConfig` from `sync`, before any I/O. — Verify: `sync_upload_concurrency_is_bounded`, `options_reject_zero_and_conflicting_values`, `zero_concurrency_is_rejected_before_local_or_remote_io`, and `conflicting_options_fail_before_any_local_or_remote_io`.
- **R11.** On a target other than Linux, macOS or Windows, `sync` MUST return `SyncError` with `ErrorKind::Unsupported` naming the
  OS/arch before walking local files or making any request, and the crate MUST still build there. — Verify: a
  `cfg`-gated unit test on the supported targets that the guard returns `Ok`, plus a compile check of the
  unsupported stub (`cargo check --target` for one unsupported target if installed; otherwise documented as not
  verifiable locally).
- **R12.** The destination listing MUST use the file info returned by the listing (no per-object fetch)
  (recommendation: blazer calls `Attrs` per object); a listing error aborts the sync with no uploads. — Verify:
  `listing_error_aborts_before_uploads` and `sync_uploads_new_files_then_skips_identical_without_deleting_cloud_only`.

## Design

`sync` is a composition layer in `src/sync/` over the public `files()` listing and upload APIs; it adds no wire
types. Phase 1 lists the destination prefix into a name-keyed map (using `files-list` cursor semantics), keeping
`contentLength`, `contentSha1`/`large_file_sha1` and `src_last_modified_millis`. Phase 2 resolves the root, walks it
using capability-relative directory handles (no symlink follow below the root) and, per regular file, builds a local record (size, mtime, SHA-1
in `Sha1` mode) and decides upload or skip via a `Comparator` enum. Phase 3 limits the number of in-flight file uploads to `concurrency`; each upload reopens the file, rechecks it is the same regular
file as the walk, and fails on a length or SHA-1 mismatch; files above the part-size threshold take the multipart
path without resume. Results are collected in a `SyncResult`; the aggregate error is a `SyncError` wrapping the
failed entries. The platform guard is a runtime `Unsupported` return from a `cfg`-selected stub so the module builds
everywhere.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| One-way, local overwrites differing remote | R1, R7 |
| Never deletes cloud-only files | R4 |
| No multipart resume | Limits & caveats (no `list_parts` use); Design |
| Failures never reported as skips | R6 |
| No symlinks below the root | R8 |
| Dry run does not write | R5 |
| Unsupported platforms error early | R11 |

## Open questions from the intent

All resolved.
- Default comparison mode: mod-time at millisecond resolution (blazer `CompareModTime`). (R2)
- Opt-in delete: out of scope for this feature and not planned. (R4)
- Duplicate options: different values for compare mode or concurrency are `InvalidConfig`, as in blazer. (R10)

## Areas of concern

1. Overwriting a newer remote object is destructive by design; the docs and the dry run are the safeguard. Owner:
   Applied AI. Covered by R5 and R7.
2. The API shape must stay compatible with `files-upload` and `large-resume`. Owner:
   Applied AI; check the integration before implementation. Covered by the Design (composition over public APIs, no wire types).
3. A file changing while it is uploaded could publish inconsistent content. Owner: Applied AI. Covered by R6
   (reopen and recheck, length and SHA-1 verification).
