---
type: Plan
title: "Bucket replication configuration (direct)"
description: "Build steps and green condition for bucket-replication-config."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-replication-config/spec.md
---
# Plan: Bucket replication configuration (direct) (from intent.md and spec.md)

Wave: 3. Depends on: foundation (Wave 0) — core-types, transport-auth, errors-retries.
Also depends on: bucket-crud (Wave 1).

## Files that change
- `src/buckets/replication.rs`: `ReplicationConfiguration { as_replication_source, as_replication_destination }`, `ReplicationRule`, read-authorization envelope type that distinguishes hidden from absent, partial-update merge
- `src/buckets/` (`BucketCreate`, `BucketUpdate`): `replication_configuration`
- `src/error.rs`: typed `ReplicationUnreadable` error kind
- `src/types/`: wire types for `asReplicationSource` / `asReplicationDestination`
- Tests: `tests/buckets_replication_config.rs`
- Fixtures: `tests/fixtures/v4/` entries `replication_config_both.json`, `replication_config_source_only.json`, `replication_config_destination_only.json`, `replication_config_null_sides.json`, `replication_config_hidden_envelope.json`, `replication_config_disabled_rule_no_priority.json`
- Demo stub: `../rust-sdk-demo/src/capabilities/bucket_replication_config.rs`
- Changie fragment: `.changes/unreleased/`

## Order of work
1. Define the types and wire shapes: request `asReplicationSource` (`replicationRules`, `sourceApplicationKeyId`) and `asReplicationDestination` (`sourceToDestinationKeyMapping`), each omitted when absent; every rule serializes all six keys `replicationRuleName`, `destinationBucketId`, `fileNamePrefix`, `includeExistingFiles`, `isEnabled`, `priority`; response envelope `{isClientAuthorizedToRead, value}` with nullable sides (R1, R8). Fixture round-trip tests first.
2. Send on create (R2); on update `None` omits the key (R3).
3. Validation before sending, on create and update: empty configuration gives `InvalidConfig` (R4); rule needs a non-empty name and a `destinationBucketId`, and more than two source rules is rejected (R5).
4. Parse list/get: disabled rules, absent `priority` decoded as 0, hidden envelope distinct from absent (R8).
5. Partial update: re-read the bucket via `b2_list_buckets`, keep the unsupplied side, send both sides, pass the read `revision` as `ifRevisionIs`; supplying both sides replaces both with no merge (R6).
6. Hidden or unreadable current configuration: typed `ReplicationUnreadable`, no `b2_update_bucket` sent; an update with `None` still succeeds (R7).
7. Fill the demo stub, add the changie fragment, run `make verify`.

## Risks
- Spec concern 1: read-merge-write is not atomic; the merged update passes `ifRevisionIs`.
- Spec concern 2: wrong key IDs are not detected by the SDK; document.
- Never replace a hidden configuration from a partial input. No clear path for destination mappings is offered (unsupported upstream). The simulator does not enforce replication, so tests are mock-driven.

## Done — green condition (ALL hold before the next feature)
- `make verify` is green; paste output.
- These tests pass and each FAILS when reverted: `bucket_replication_config_r1_serde_roundtrip_sides_and_envelope`, `bucket_replication_config_r2_create_sends_config`, `bucket_replication_config_r3_none_omits_key`, `bucket_replication_config_r4_empty_config_invalid_no_calls`, `bucket_replication_config_r5_rule_validation_table`, `bucket_replication_config_r6_partial_update_preserves_other_side`, `bucket_replication_config_r7_hidden_config_blocks_partial_update`, `bucket_replication_config_r7_none_update_proceeds_when_hidden`, `bucket_replication_config_r8_parses_disabled_missing_priority_hidden_null_sides`.
- A `.changes/unreleased` changie fragment is added.
- The demo stub ../rust-sdk-demo/src/capabilities/bucket_replication_config.rs is filled and `cargo run` (simulator) reports `bucket-replication-config` as PASS (not PENDING).
If not green after 3 attempts: file an issue "bucket-replication-config: <blocker>", mark the demo stub Skipped with the issue link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/bucket_replication_config.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("bucket-replication-config")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `bucket-replication-config` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.

## Constructors, hidden state and test boundaries

Provide documented public constructors and setters for each non-exhaustive input type. A new rule
is enabled with priority 128, empty prefix and `includeExistingFiles = false`; response parsing still
accepts an omitted priority as zero. Preserve existing raw JSON input and response paths and expose
a typed accessor distinguishing absent, hidden and visible configurations.

For a partial update, query `b2_list_buckets` with `bucketId` (the existing `get` method takes a
name), then merge. An absent envelope or authorized null value is an empty configuration and may
be initialized; an unauthorized envelope or failed read is unreadable and prevents the update. Add
`bucket_replication_config_r6_partial_update_on_unset_config_sends_supplied_side` for both absent
and authorized-null cases, asserting the supplied side and exactly one update. Hidden-state tests
assert zero updates; merge tests verify the untouched side and caller-supplied revision separately.
