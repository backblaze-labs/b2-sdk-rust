---
type: Spec
title: "Bucket replication configuration (direct)"
description: "Numbered requirements and design for the direct ReplicationConfiguration on bucket create and update."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-replication-config/intent.md
---

# Spec: Bucket replication configuration (direct)
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `bucket.replication_config`.

## What it does
Models `ReplicationConfiguration { as_replication_source, as_replication_destination }` with both sides optional, serializes it on create and update, and parses it from list/get. For an update that supplies only one side it reads the bucket's current configuration, keeps the other side, and sends the merged result.

## What it does not do
Does not create or validate the application keys the configuration names, and does not check their capabilities. Does not report live per-file replication progress. No merge of rules into an existing source (that is `bucket-replication-helper`). No clearing of destination mappings: a nil or empty mapping is not a documented clear operation, so the SDK does not offer one.

## Limits & caveats
An empty configuration (both sides absent) is rejected locally with `InvalidConfig`, because the service treats it ambiguously. A partial update needs a readable existing configuration; without the read capabilities it returns an error rather than risking the other side. A source supports at most two rules. The simulator does not enforce replication.

Sources: Core SDKs page §9 (defaults); the Blazer usage guide ("Work with buckets" and the matching
reference rows); the B2 Native API v4 bucket endpoints. Where the usage guide and the Core SDKs page
disagree, the Core SDKs page wins.

## Requirements

- **R1.** `ReplicationConfiguration` MUST serialize to `asReplicationSource` (`replicationRules`, `sourceApplicationKeyId`) and `asReplicationDestination` (`sourceToDestinationKeyMapping`), each optional — Verify: serde round-trip test against a verbatim v4 fixture with both sides and with each side alone.
- **R2.** `BucketCreate::replication_configuration` MUST send the configuration on `b2_create_bucket` — Verify: unit test asserts the request body.
- **R3.** `BucketUpdate::replication_configuration` of `None` MUST omit the key, leaving replication unchanged — Verify: serialization test asserts absence.
- **R4.** A configuration with neither side set MUST be rejected with `InvalidConfig` before sending, on both create and update — Verify: test asserts `InvalidConfig` and zero transport calls.
- **R5.** A rule MUST carry a non-empty `replicationRuleName` and a `destinationBucketId`; more than two source rules MUST be rejected locally — Verify: table test over missing name, missing destination and three rules.
- **R6.** A partial update (one side supplied) MUST read the current configuration via `b2_list_buckets`, merge the unsupplied side unchanged, and send both sides — Verify: mock returns an existing configuration and the test asserts the sent body contains the preserved side byte-for-byte.
- **R7.** If the current configuration cannot be read during a partial update (permission or missing role), the update MUST fail with a typed error and MUST NOT send `b2_update_bucket` — Verify: mock returns `unauthorized` on the read and the test asserts zero update calls.
- **R8.** `list`/`get` MUST parse `replicationConfiguration`, including disabled rules and rules whose `priority` is unset — Verify: parse test with a disabled rule and a missing priority.

## Design

`src/buckets/replication.rs` defines `ReplicationConfiguration`, `ReplicationSource`, `ReplicationRule`, `ReplicationDestination` (all `#[non_exhaustive]`, with key IDs as newtypes from `core-types`). `BucketUpdate::replication_configuration` is `Option<ReplicationConfiguration>`. The merge step is an `async fn` that calls `BucketsClient::get`, merges two plain structs in a pure function, and returns the body; the pure merge is what the tests exercise most. There is no clear path.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Offline unit-testable | R1-R8 via the mock transport |
| Async, shared session | `bucket-crud` executor path |
| Unset keeps, empty rejected | R3, R4 |
| Partial update safety | R6, R7 |
| No key provisioning | Out of scope; key IDs are inputs |

## Open questions from the intent

- Partial update preservation: resolved, read-merge-write with a typed failure. (R6, R7)

## Areas of concern

1. The read-merge-write is not atomic: another writer can change the bucket between read and write. Owner: Applied AI; use `if_revision_is` from `bucket-crud` R7 on the merged update.
2. Wrong key IDs are accepted by the SDK and fail at the service or silently stop replication. Owner: caller; documented, and the helper's key table is cross-referenced.
