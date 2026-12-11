---
type: Plan
title: "Sync a local directory to a bucket prefix"
description: "Files, order of work and green condition for the one-way local-directory push to a bucket prefix."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/client-sync/spec.md
---

# Plan: Sync a local directory to a bucket prefix

The requirements and intent are in `docs/product-specs/features/client-sync/spec.md` and `docs/product-specs/features/client-sync/intent.md`.
Wave: 4 (after Wave 3). Depends on: foundation (Wave 0), `files-upload` and `files-list` (and `large-multipart` above the part-size threshold).

## Files that change
- `src/sync/mod.rs` (new; not in the ARCHITECTURE module map, add it there): `sync`, `SyncOptions`, `SyncResult`, `SyncError`, `Comparator` (mod-time, size, SHA-1, none).
- `src/sync/walk.rs`, `src/sync/platform.rs` (new): capability-relative traversal and reopen without symlink follow below the root; `cfg`-selected `Unsupported` stub for other targets.
- `src/lib.rs`: re-export the sync surface. `Cargo.toml`: add capability-based filesystem dependencies for supported targets. `src/types/ids.rs`: preserve and decode B2 `unverified:<sha1>` values without losing the unverified status.
- `src/files/mod.rs`: reuse listing pagination while retaining names for malformed entries. `src/files/upload.rs` and `src/files/large_upload.rs`: track bounded multipart cleanup so cooperative sync cancellation can await it.
- `tests/client_sync.rs` (new): the spec's tests on the simulator.
- `../rust-sdk-demo/src/capabilities/client_sync.rs`: fill the stub.
- `.changes/unreleased/<fragment>.yaml`.

## Public API and cancellation contract

- Expose `async fn sync(client: &Client, bucket: &BucketId, prefix: &str, root: &Path, options: SyncOptions) -> Result<SyncResult, SyncError>`. `SyncError` owns the partial `SyncResult` and a crate `Error`; `result()` exposes the partial result and `kind()` delegates to `Error::kind()`. Add non-exhaustive `ErrorKind::Unsupported`, `ErrorKind::Cancelled`, and `ErrorKind::PartialFailure` variants. Invalid options use the existing `ErrorKind::InvalidConfig`; per-file errors retain their own `ErrorKind` and source. Listing failures preserve their underlying crate error and return an empty upload result.
- Provide an SDK-owned, cloneable `SyncCancellation` handle with `new()` and `cancel()`, accepted by `SyncOptions::with_cancellation(handle)` (no Tokio types in public signatures). Make public sync option and result types non-exhaustive; no upload-options passthrough is required by this feature. On cancellation, stop scheduling, cooperatively stop and drain active filesystem walks and hashes (an in-progress filesystem call must return first), abort and drain in-flight uploads, and return `ErrorKind::Cancelled` with completed results and no cancelled paths in `failed`. Dropping a non-resumable multipart upload invokes its existing drop cleanup; await explicit bounded cleanup where available. Completed remote writes are not rolled back. If the caller drops the sync future, no partial result can be returned; document that cleanup is best effort and requires the runtime to remain alive. Wait up to 30 seconds for any in-flight multipart start to yield its ID before aborting upload tasks; if the start response is lost, an in-flight upload is aborted, or cleanup fails, report that the remote outcome may be unknown. Never promise cancellation of a request whose server-side outcome is unknown.
- `SyncOptions::default()` selects `ModTime`, concurrency 4, no cancellation handle, and no dry run. Chain `.with_compare(Comparator::Sha1).with_dry_run(true).with_concurrency(1).with_cancellation(handle)` to select each option; conflicting duplicate values and zero concurrency return `InvalidConfig` from `sync` before I/O.
- Build remote names from platform `Path` components, not textual backslash replacement. Add Unix tests proving a literal backslash is preserved or rejected according to file-name validation and `cfg(windows)` tests for Windows separators. Existing CI runs on Linux; report Windows execution as unverified unless a Windows runner is actually used.

## Order of work
1. Options validation: conflicting compare mode or concurrency is `InvalidConfig` before any I/O; concurrency below 1 rejected (R10).
2. Platform guard: `Unsupported` naming OS/arch before any filesystem or network access; crate builds everywhere (R11).
3. Resolve root (follow a symlinked root, reject a non-directory before any B2 request) and walk through directory handles without following inner symlinks, and reopen every path component without following symlinks (R8).
4. Remote naming: `prefix + relative path`, `/` separators, trailing `/` on prefix, over-1,024-byte names are `failed` (R9).
5. Phase 1 listing from the `files-list` info (no per-object fetch); accept the documented `unverified:<sha1>` wire form while preserving its status. A page or transport listing error aborts with no uploads (R12, R4).
6. Comparator table and upload metadata (`src_last_modified_millis`, SHA-1, `large_file_sha1`) (R2, R3, R7).
7. Bounded-concurrency uploads via `Semaphore`; reopen and recheck each file, length and SHA-1 verification, cancel a started large file on failure; dry run issues no writes (R5, R6, R1).
8. Collect `SyncResult` (sorted `uploaded`, `skipped`, `failed`, `bytes_uploaded`) and the aggregate error (R1, R6).
9. Add simulator-backed cancellation coverage for partial results, cancelled-path exclusion, and multipart cleanup; add a drop test and document its best-effort limitation.
10. Fill the demo stub and add the changie fragment.

## Risks
- Area 1 (destructive overwrite of a newer remote): dry run and docs are the safeguard (R5, R7).
- Area 2 (API shape must stay compatible with `files-upload` and `large-resume` as they land): revisit the plan against the landed APIs before implementing.
- Area 3 (file changes during upload): reopen, recheck and verify length/SHA-1 (R6).
- The local toolchain exposes only `aarch64-apple-darwin`; unsupported-target compile and Windows execution have not been verified locally.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These tests pass and each must fail when its corresponding behavior is reverted: `sync_uploads_new_and_changed_files`, `compare_modes_table_test`, `modification_times_compare_at_millisecond_resolution`, `large_file_checksum_from_listing_skips_matching_source`, `sync_uploads_new_files_then_skips_identical_without_deleting_cloud_only`, `dry_run_makes_no_write_calls_and_reports_planned_files`, `individual_upload_failure_does_not_stop_other_files`, `malformed_listed_file_is_isolated_without_blocking_other_uploads`, `skip_checks_source_identity_after_the_walk`, `upload_stream_rejects_path_replacement_after_open`, `changed_multipart_source_is_cancelled_without_finishing_or_replacing_destination`, `comparison_modes_and_remote_newer_overwrite`, `symlink_root_is_followed_but_inner_symlinks_are_ignored`, `file_root_is_rejected_before_destination_listing`, `remote_names_join_components_and_enforce_byte_limit`, `overlong_remote_name_is_failed_without_uploading`, `sync_upload_concurrency_is_bounded`, `zero_concurrency_is_rejected_before_local_or_remote_io`, `conflicting_options_fail_before_any_local_or_remote_io`, `listing_error_aborts_before_uploads`, `sync_cancellation_returns_partial_result_and_excludes_cancelled_file`, `sync_waits_for_active_walk_on_cancellation`, `sync_waits_for_active_hash_on_cancellation`, `cancellation_stops_and_drains_blocking_hash`, `cancelled_walk_stops_before_enumerating`, `cancellation_waits_for_started_file_id_then_cancels_it`, `cancellation_reports_unknown_start_outcome_when_response_stalls`, `cancellation_reports_unknown_single_upload_outcome`, `sync_drop_cleans_up_started_multipart`, `unix_literal_backslash_is_not_a_separator`, and the Windows-gated component test. Mutation-check the relevant implementation gates; a surviving or untested requirement remains unfinished.
- A simulator-backed unverified-checksum listing test checks one matching entry and a second upload. A multipart source-mutation test checks zero finish calls, cancellation, and preservation of the prior destination version. `no_per_object_info_calls` compares simulator call counts and requires no `b2_get_file_info` calls during sync.
- R11: a `cfg`-gated test asserts the supported-platform guard returns `Ok`; run `cargo check` for an unsupported target if installed, or explicitly report that it was not verifiable.
- The Unix path-component test asserts that a literal backslash remains in one name component; the Windows-gated test asserts that two Windows components become `dir/file`. Both use platform path semantics as the oracle; a Linux run does not establish the Windows result. Non-UTF-8 path components fail that file.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/client_sync.rs` filled; `cargo run` (simulator) reports `client-sync` PASS (not PENDING).

## If the green condition fails

If not green after 3 attempts: file issue "client-sync: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/client_sync.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("client-sync")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `client-sync` with
**every** subcheck `PASS` (not a single stub flip). The existing offline unit tests remain required alongside this simulator-backed demo.
