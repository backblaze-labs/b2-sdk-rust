---
type: Plan
title: "Bucket replication helper (merge rule and key mapping)"
description: "Build steps and green condition for bucket-replication-helper."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-replication-helper/spec.md
---
# Plan: Bucket replication helper (merge rule and key mapping)

Requirements R1–R10 are defined in the [spec](../../../product-specs/features/bucket-replication-helper/spec.md); the [intent](../../../product-specs/features/bucket-replication-helper/intent.md) supplies context.

Wave: 3. Depends on: foundation (Wave 0) — core-types, transport-auth, errors-retries.
Also depends on: bucket-replication-config (same wave; build it first) and bucket-crud.

## Files that change
- `src/buckets/replication_helper.rs`: `setup_replication(source, destination, source_key_id, destination_key_id, options)`, `ReplicationOptions`, `replication_status(bucket)`, a partial-state error variant naming the destination as already updated
- `src/buckets/replication.rs`: reuse types and merge/envelope rules from `bucket-replication-config` (R10); no duplication
- Tests: `tests/buckets_replication_helper.rs`
- Fixtures: `tests/fixtures/v4/` entries `replication_helper_source_two_rules.json`, `replication_helper_destination_mappings.json`, `replication_status_disabled_rule.json`, `replication_status_hidden_envelope.json`
- Demo stub: `../rust-sdk-demo/src/capabilities/bucket_replication_helper.rs`
- Changie fragment: `.changes/unreleased/`

## Order of work
1. Option-to-rule mapping and defaults: `replicationRuleName`, `priority`, `fileNamePrefix`, `includeExistingFiles`, new rule `isEnabled: true`; default name `replicate-<destinationBucketId>-<first 4 bytes of SHA-1(fileNamePrefix) as 8 lowercase hex>` (empty prefix gives `replicate-<id>-da39a3ee`); default priority 128 for the first rule, else highest existing plus 5 capped at 2147483647 (R7). Unit test first.
2. Local validation: distinct bucket IDs, non-empty key IDs, priority within 1..=2147483647, at most two source rules, all `InvalidConfig` with zero updates (R6).
3. Read both buckets via `get` before any write, building on `bucket-replication-config` R6-R8 (R1, R10).
4. Merge the rule by name: identical enabled rule means no duplicate and no source update; a differing or disabled same-name rule is `InvalidConfig`; preserve other rules (R2).
5. Merge the key mapping: preserve other entries; conflicting existing mapping or a different `sourceApplicationKeyId` is `InvalidConfig`; set the source key ID only when the source has none (R3). A rule present with a missing mapping is a destination-only repair.
6. Update destination first, then source; assert call order (R4). Set each update's `if_revision_is` to the revision of that bucket from step 3, not the later reread performed by `bucket-replication-config`. Test a concurrent revision bump before each update: the stale update must conflict and preserve the concurrent change.
7. Source-update failure after destination success returns an error identifying the partial state and that retrying with the same inputs completes setup; no rollback or silent retry; retry test (R5). Return the resulting configuration.
8. `replication_status(bucket)`: all source rules including disabled, empty list when none, error on hidden or unreadable (R8).
9. Guard that no `b2_*_key` endpoint is ever called (R9).
10. Fill the demo stub, add the changie fragment, run `make verify`.

## Risks
- Spec concern 1: partial state after a source failure; made visible by the R5 error.
- Spec concern 2: wrong or under-privileged keys are undetected; the docs key table is the mitigation.
- Spec concern 3: concurrent read-merge-write races; use `if_revision_is`.
- Updates are non-atomic and ordered destination-first; do not reorder. Must reuse, not reimplement, the config merge from `bucket-replication-config`.

## Done — green condition (ALL hold before the next feature)
- `make verify` is green; paste output.
- These tests pass and each FAILS when reverted: `bucket_replication_helper_r1_reads_precede_updates`, `bucket_replication_helper_r2_preserves_rules_and_idempotent`, `bucket_replication_helper_r3_preserves_mappings_and_conflicts`, `bucket_replication_helper_r4_destination_updated_first`, `bucket_replication_helper_r5_source_failure_partial_state_and_retry`, `bucket_replication_helper_r6_local_validation_table`, `bucket_replication_helper_r7_option_mapping_and_defaults`, `bucket_replication_helper_r8_status_disabled_hidden_unauthorized`, `bucket_replication_helper_r9_no_key_endpoints`.
- A `.changes/unreleased` changie fragment is added.
- The demo stub ../rust-sdk-demo/src/capabilities/bucket_replication_helper.rs is filled and `cargo run` (simulator) reports `bucket-replication-helper` as PASS (not PENDING).
If not green after 3 attempts: file an issue "bucket-replication-helper: <blocker>", mark the demo stub Skipped with the issue link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/bucket_replication_helper.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("bucket-replication-helper")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `bucket-replication-helper` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.


## Public API and concurrency contract

A `Bucket` contains data, not a client. Expose `setup_replication` with explicit source and
destination `BucketsClient` references and `BucketId` references, plus the two key ID strings and
`ReplicationOptions`; it returns `Result<ReplicationSetup, Error>`, whose result contains the
resulting source and destination configurations. `replication_status` takes a `BucketsClient` and
a `BucketId` and returns `Result<Vec<ReplicationRule>, Error>`. The two clients can be from
different accounts. All inputs and the non-atomic partial-update error are documented.

Use the first read's revision for each corresponding update. A reread inside the direct partial
update may preserve the other side, but must never replace this revision with a newer one. Tests
cover a stale source or destination revision and verify no concurrent entry is lost. Add a fixed
nonempty-prefix hash vector and a source-only repair case. Planned fixture filenames above describe
files to be added by this feature, not references to existing files.
