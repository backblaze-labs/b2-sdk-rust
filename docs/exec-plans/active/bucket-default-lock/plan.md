---
type: Plan
title: "Bucket default Object Lock"
description: "Build steps and green condition for bucket-default-lock."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-default-lock/spec.md
---
# Plan: Bucket default Object Lock (from intent.md and spec.md)

Wave: 3. Depends on: foundation (Wave 0) — core-types, transport-auth, errors-retries.
Also depends on: bucket-crud (Wave 1).

## Files that change
- `src/buckets/default_lock.rs`: `DefaultRetention` (mode `governance`|`compliance`, period duration and unit `days`|`years`, catch-all for unknown values), `Keep`/`Clear` update value, `fileLockConfiguration` envelope parsing
- `src/buckets/` (`BucketCreate`: `file_lock_enabled` only, no retention field; `BucketUpdate`: `file_lock_enabled`, `default_retention`)
- `src/types/`: wire types
- Tests: `tests/buckets_default_lock.rs`
- Fixtures: `tests/fixtures/v4/` entries `file_lock_compliance.json`, `file_lock_null_mode.json`, `file_lock_hidden_envelope.json`, `file_lock_unknown_mode.json`, `object_lock_not_enabled_error.json`
- Demo stub: `../rust-sdk-demo/src/capabilities/bucket_default_lock.rs`
- Changie fragment: `.changes/unreleased/`

## Order of work
1. Define `DefaultRetention` and its serialization `{"mode":..., "period":{"duration":N,"unit":...}}` (R2). Fixture serde test first.
2. Create: `file_lock_enabled(true)` sends `fileLockEnabled: true`, `false` omitted (R1). The create builder has no default-retention method, so `defaultRetention` is absent from the create body by construction (R2).
3. Update: `default_retention` `Keep` omits the key; `Clear` sends `"defaultRetention":{"mode":null}` (recommendation, confirm live before release) (R3).
4. Parse the `fileLockConfiguration` envelope; hidden is distinct from not-enabled; null mode or unit means no default; unknown mode maps to the catch-all (R4).
5. Validation: zero period and mode-without-period (or the reverse) give `InvalidConfig` (R5).
6. No disable path: never send `fileLockEnabled: false`; on update pre-read the bucket and send `true` only when enabling a bucket that does not already have it (R6).
7. Surface service errors via `b2_code()` (R7); never touch `b2_update_file_retention` (R8).
8. Fill the demo stub, add the changie fragment, run `make verify`.

## Risks
- Spec concern 1: a wrong compliance default is permanent for affected files; docs warn and examples are reviewed.
- Spec concern 2: adding default retention to the create body would diverge from blazer v0.10.1; the R2 create-body assertion guards it.
- The `Clear` form is an unconfirmed recommendation (live confirmation is out of the autonomous run, per the master plan). Object Lock cannot be enabled on restricted or source-replicating buckets; the service error is surfaced, not pre-checked.

## Done — green condition (ALL hold before the next feature)
- `make verify` is green; paste output.
- These tests pass and each FAILS when reverted: `bucket_default_lock_r1_create_sends_file_lock_enabled`, `bucket_default_lock_r2_serde_update_body_and_create_omits_retention`, `bucket_default_lock_r3_keep_omits_clear_sends_null_mode`, `bucket_default_lock_r4_parses_compliance_null_hidden_unknown`, `bucket_default_lock_r5_invalid_period_rejected`, `bucket_default_lock_r6_no_disable_and_locked_update_omits_flag`, `bucket_default_lock_r7_service_error_code`, `bucket_default_lock_r8_no_file_retention_calls`.
- A `.changes/unreleased` changie fragment is added.
- The demo stub ../rust-sdk-demo/src/capabilities/bucket_default_lock.rs is filled and `cargo run` (simulator) reports `bucket-default-lock` as PASS (not PENDING).
If not green after 3 attempts: file an issue "bucket-default-lock: <blocker>", mark the demo stub Skipped with the issue link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/bucket_default_lock.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("bucket-default-lock")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `bucket-default-lock` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.


## API, state read and documentation

Keep the existing public `BucketCreate.file_lock_enabled: Option<bool>` for compatibility; omit
`None` and `Some(false)` on serialization. Add an analogous update field: false is ignored and
only true can request enablement. An enable update reads the bucket by ID, omits the flag when
already enabled, and sends true when disabled. If the read fails or its envelope is hidden,
return a typed unreadable-state error without an update. Use the read revision unless the caller
provided one; test hidden, already-enabled, disabled, false and stale-revision paths.

Keep `Bucket.file_lock_configuration` as raw data and add a typed accessor. Typed retention
requires a mode and a period by construction. Reject zero duration before a network call and
assert malformed response data cannot construct a mode without a period. The service owns the
upper retention bound (including years conversion); surface its error unchanged. B2 documents
[retention limits](https://www.backblaze.com/docs/cloud-storage-object-lock).

Document the irreversible nature of Object Lock and compliance retention, the required
permissions, clear's unconfirmed service behavior (tracked in #49), and the lack of a disable
operation. Include a compiling example of create-with-lock followed by update-with-retention,
Keep versus Clear, and invalid duration. Fixture names above are proposed new files.
