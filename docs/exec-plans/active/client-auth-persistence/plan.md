---
type: Plan
title: "Persist authorization across restarts"
description: "Files, order of work and green condition for the file-backed session store that reuses authorization across restarts."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/client-auth-persistence/spec.md
---

# Plan: Persist authorization across restarts (from intent.md and spec.md)
Wave: 3. Depends on: foundation (Wave 0), `transport-auth` (builds on its `SessionStore` trait, in-memory default and refresh gate).

The existing public `FileStore` name remains available, with `FileSessionStore` as an alias. The `SessionStore` trait changes:
`load` and `save` return `Result<_, SessionStoreError>`, and `clear` is added. This is a
breaking change for custom store implementations in the unreleased SDK. `ClientOptions::session_store`
accepts an `Arc<dyn SessionStore>`. Storage I/O errors map to `ErrorKind::SessionStore`, retaining a
source error; invalid cache data is a miss. On refresh, install the newly authorized in-memory session before saving; clear/save failures are non-fatal and observable via `Client::take_persistence_warnings` (D6). Keyed clear is best effort without cross-process locking (D5).

## Files that change
- `src/auth/store.rs`: `FileSessionStore` (load/save/clear), the versioned JSON session document, `SessionStoreError::{Invalid, Io}`, mode checks (unix), atomic write.
- `src/auth/mod.rs`: re-export `FileStore` and `SessionStoreError`; completeness check for a loaded session.
- `src/client.rs`: `Client::new` order (load, key-ID check, completeness, endpoint validation, adopt or authorize, save); the `ClientOptions` session-store option; clear-then-save on the 401 refresh path.
- `src/lib.rs`: re-export the public store type.
- `tests/client_auth_persistence.rs` (new): the spec's tests, driven by `MockTransport` and a temp dir.
- `../rust-sdk-demo/src/capabilities/client_auth_persistence.rs`: fill the stub.
- `.changes/unreleased/<fragment>.yaml`.

## Order of work
1. Define the session document (version field; key ID, account ID, token, three URLs, part sizes, allowed buckets/prefix/capabilities; no application key) with a redacting token wrapper (R1, R11). Tests first: `file_store_never_writes_application_key`, `round_trip_preserves_restricted_scope`, `debug_of_session_hides_token`.
2. Implement `load`: parent-dir and file mode checks (unix), bounded read of 1 MiB + 1 byte, `Ok(None)` for missing file/dir, `Err(Invalid)` for corrupt/oversized, `Err(Io)` otherwise (R4, R9).
3. Implement `save`: serialize, reject over 1 MiB leaving the old file, create parent 0700, unique sibling temp created exclusively at 0600, write, fsync, rename, remove temp on any failure; Windows rename retry up to 2 s (R4, R5).
4. Implement `clear` (not-found is fine) and serialize store operations in-process (R6, R10).
5. Wire `Client::new`: load, compare key ID (R7), completeness (R4), foundation endpoint validation before any token is sent (R8), adopt (no authorize, R2) or authorize and save (R3); `Invalid` is a miss, other errors are returned (R9). Run file work on `spawn_blocking`.
6. Wire the 401 refresh path: attempt keyed clear, re-authorize, install the session in memory, save; record clear/save failures in a bounded shared warning channel even if the awaiting future is cancelled (R6, D5, D6).
7. Fill the demo stub and add the changie fragment. Add a compile-tested example describing cache misses, errors, permissions, no at-rest encryption, and Windows limitations. Pin the versioned camelCase format with an independent fixture; exercise concurrent separate store instances.

## D5/D6 verification

- `auth::store::persistence_tests::separate_process_replacement_interleaves_with_keyed_clear` synchronizes a separate process between the keyed read and removal; `keyed_clear_reports_remove_failure` covers a portable remove failure. Unix mode checks remain platform-specific.
- `client::tests::coalesced_refresh_failures_produce_one_warning_per_step` checks 16 simultaneous 401s against a failing store. On Unix, `concurrent_refresh_store_failures_coalesce_and_stale_cache_recovers` additionally uses a real FileStore with unsafe mode to force both failures and verifies a restart from the stale cache. `repeated_refresh_failures_are_reported_after_each_drain` checks repeated failures.
- `persistence_warning_queue_bounds_memory_and_reports_overflow` pins the earliest 64 records, ordering, overflow count and reset.

## Risks
- Area 1 (token on disk is a bearer secret): no encryption at rest; mitigated by 0600/0700 and never writing the key (R5, R9, R1). Review the temp-file cleanup paths.
- Area 2 (cached endpoints are a trust boundary): R8 must run before the first request using the cached token; the test asserts no token reaches the tampered host.
- Area 3 (mode check errors instead of re-authorizing): intended (blazer parity); the error must name the path and the required mode (R9).
- Unix-only mode assertions: gate with `cfg(unix)`; Windows behavior is not verifiable locally.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `file_store_never_writes_application_key`, `round_trip_preserves_restricted_scope`, `restart_reuses_session_without_authorize`, `missing_file_authorizes_and_persists`, `corrupt_truncated_and_oversized_files_reauthorize`, `load_reports_invalid_for_corrupt_and_oversized`, `oversized_save_keeps_existing_file`, `write_is_atomic_and_private`, `refresh_clears_then_updates_store`, `other_key_id_session_is_ignored`, `tampered_endpoint_is_rejected_and_no_token_sent`, `unwritable_dir_returns_io_error`, `loose_file_mode_is_error_not_miss`, `loose_parent_mode_is_error_not_miss`, `concurrent_writers_leave_valid_document`, `debug_of_session_hides_token`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/client_auth_persistence.rs` filled; `cargo run` (simulator) reports `client-auth-persistence` PASS (not PENDING).
If not green after 3 attempts: file issue "client-auth-persistence: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/client_auth_persistence.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("client-auth-persistence")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `client-auth-persistence` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
