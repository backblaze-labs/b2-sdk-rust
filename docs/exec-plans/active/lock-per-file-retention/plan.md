---
type: Plan
title: "Per-file retention (Object Lock)"
description: "Files, order of work, risks and green condition for files().update_retention and the retention read states."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/lock-per-file-retention/spec.md
---

# Plan: Per-file retention (Object Lock) (from intent.md and spec.md)
Wave: 3. Depends on: foundation (Wave 0); `files-metadata` and `files-list` (Wave 1, the read paths that decode `fileRetention`).

## Files that change
- `src/object_lock.rs` — `update_retention`, `UpdatedRetention`, `FileRetentionState`, request/response wire structs.
- `src/types/` (core-types) — `FileRetention`, `RetentionMode` (`Unknown(String)`), `UpdateRetentionOptions` stub (the bypass marker is completed by `lock-bypass-governance`).
- `src/client.rs` / `src/files/` — expose `files().update_retention`; wire the retention envelope into file-info and listing parsing.
- `tests/object_lock.rs` — the tests named below, on `MockTransport`.
- `tests/fixtures/v4/` — verbatim `b2_update_file_retention` responses (flat and envelope), a file-info fixture with `isClientAuthorizedToRead: false`, a null-value fixture, and a 400 compliance-shortening error.
- `.changes/unreleased/` — changie fragment.
- `../rust-sdk-demo/src/capabilities/lock_per_file_retention.rs` — fill the stub.

## Order of work
1. Add `RetentionMode` (`governance`/`compliance`, `Unknown(String)` round-trip, rejected on write) and `FileRetention` with millisecond `retain_until` (R2, R3).
2. Add `UpdateRetentionOptions` with `Default` = no bypass; always serialize `bypassGovernance` on this call (R1).
3. Implement `files().update_retention(file_id, file_name, Option<FileRetention>, UpdateRetentionOptions)` via the shared authorized JSON POST helper to `/b2api/v4/b2_update_file_retention` (R1, R9).
4. Local validation before any request: empty `file_id`/`file_name`, `Unknown` mode, pre-epoch or overflowing `SystemTime`, using `ErrorKind::InvalidConfig` (R2, R3, R8).
5. `None` sends `{"mode": null, "retainUntilTimestamp": null}` with both keys present; the bypass flag follows the options only (R4).
6. Parse the response into `UpdatedRetention`, accepting the flat object and the `{ isClientAuthorizedToRead, value }` envelope; use `FileRetentionState::{Set, Unset, Unauthorized}` so unreadable never becomes unset (R5).
7. Decode read-path `fileRetention` into `FileRetentionState::{Set, Unset, Unauthorized}` in file info and listing (R6).
8. Confirm permanent 4xx refusals surface through the shared classifier without replay or request rewrite; transient errors follow the shared idempotent policy (R7); assert the future is `Send` (R10).
9. Rustdoc: compliance is irreversible, no default mode, millisecond unit.
10. Add the changie fragment and fill the demo stub (simulator must model retention and refuse compliance shortening).

- **Simulator endpoint work:** Model Object Lock enabled state and per-version retention; implement `b2_update_file_retention` with read-back through file info and listings. Apply the documented governance/compliance transition rules and bypass requirements, reject missing/mismatched file identifiers and lock-disabled buckets, and return 405 `method_not_allowed` for hide markers; rejected requests must not mutate retention.
- Add failing tests for unset, set, extension, forbidden shortening/clearing, version isolation and read-back; enable existing demo checks with an isolated seeded lock-enabled bucket and synthetic times. Sources: [update retention](https://www.backblaze.com/apidocs/b2-update-file-retention), [Object Lock](https://www.backblaze.com/docs/cloud-storage-object-lock), and R1–R10.

## Risks
- Area of concern 1 (compliance retention is irreversible): no default mode, rustdoc warning, `Unknown` rejected on write (R2, R3).
- Area of concern 2 (seconds vs milliseconds): conversion and pre-epoch tests (R3).
- Area of concern 3 (unauthorized read looks unprotected): three-way `FileRetentionState` (R6).
- `UpdateRetentionOptions` is shared with `lock-bypass-governance`; the later feature reuses `files::delete::BypassGovernance`. A successful unreadable response returns `Unauthorized`, never an error or unset state.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `update_retention_request_body`, `retention_mode_wire_strings`, `retention_mode_unknown_roundtrip`, `unknown_mode_rejected_without_request`, `retain_until_millis_conversion`, `retain_until_before_epoch_rejected`, `clear_retention_body_has_null_mode_and_timestamp`, `clear_retention_without_bypass_sends_false`, `update_retention_response_parsing`, `update_retention_response_envelope_shape`, `retention_unauthorized_not_unset`, `retention_unset_from_null_value`, `compliance_shortening_error_classified`, `empty_identifiers_rejected_without_request`, `update_retention_refreshes_expired_token`, `update_retention_future_is_send`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/lock_per_file_retention.rs` filled; `cargo run` (simulator) reports `lock-per-file-retention` PASS (not PENDING).

## If the green condition fails

If not green after 3 attempts: file issue "lock-per-file-retention: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/lock_per_file_retention.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("lock-per-file-retention")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `lock-per-file-retention` with
**every** subcheck `PASS` (not a single stub flip). The existing `MockTransport` unit tests remain required alongside this simulator-backed demo.
