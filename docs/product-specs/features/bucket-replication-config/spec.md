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

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: source rule and destination key mapping persisted and matched
readback. The exact partial-update request, unreadable-state protection and replication payload
delivery remain unverified live.
[Demo evidence](../../live-verification.md#bucket-settings-and-keys).

## What it does
Models `ReplicationConfiguration { as_replication_source, as_replication_destination }` with both sides optional, serializes it on create and update, and parses it from list/get. For an update that supplies only one side it reads the bucket's current configuration, keeps the other side, and sends the merged result.

## What it does not do
Does not create or validate the application keys the configuration names, and does not check their capabilities. Does not report live per-file replication progress. No merge of rules into an existing source (that is `bucket-replication-helper`). No clearing of destination mappings: a nil or empty mapping is not a documented clear operation, so the SDK does not offer one (blazer `b2/b2.go:371-374`: clearing is unsupported by the high-level representation).

## Limits & caveats
An empty configuration (both sides absent) is rejected locally with `InvalidConfig`, matching blazer's `validateReplicationConfiguration` (`b2/baseline.go:326-334`): a configuration is empty when it has no source (no `sourceApplicationKeyId` and no rules) and no destination. A partial update needs a readable existing configuration; without the read capabilities it returns an error rather than risking the other side. A source supports at most two rules (blazer enforces this in the helper only, `b2/replication.go:20-27,208-210`; the direct path leaves it to the service). The simulator does not enforce replication.

Sources: Core SDKs page §9 (defaults); the Blazer usage guide ("Work with buckets" and the matching
reference rows); the B2 Native API v4 bucket endpoints. Where the usage guide and the Core SDKs page
disagree, the Core SDKs page wins. Wire shapes and behavior were verified against blazer
(`internal/b2types/b2types.go`, `b2/baseline.go`, `b2/replication.go`, `docs/b2-contracts.md`; path:line cited per
requirement); Rust-specific choices are verified as described by each requirement.

## Requirements

- **R1.** `ReplicationConfiguration` MUST serialize in requests to `asReplicationSource` (`replicationRules`, `sourceApplicationKeyId`) and `asReplicationDestination` (`sourceToDestinationKeyMapping`), each optional and omitted when absent (blazer `internal/b2types/b2types.go:596-604`); each rule MUST serialize all six keys `replicationRuleName`, `destinationBucketId`, `fileNamePrefix`, `includeExistingFiles`, `isEnabled`, `priority` with none omitted (`b2types.go:606-613`). In responses the configuration arrives wrapped as `{"isClientAuthorizedToRead": bool, "value": {...}}` and the sides may be `null` (`b2types.go:590-594`) — Verify: serde round-trip test against a verbatim v4 fixture with both sides, with each side alone, with `null` sides, and with the response envelope.
- **R2.** `BucketCreate::replication_configuration` MUST send the configuration on `b2_create_bucket` — Verify: unit test asserts the request body.
- **R3.** `BucketUpdate::replication_configuration` of `None` MUST omit the key, leaving replication unchanged — Verify: serialization test asserts absence.
- **R4.** A configuration with no source (empty `sourceApplicationKeyId` and no rules) and no destination MUST be rejected with `InvalidConfig` before sending, on both create and update (blazer `b2/baseline.go:326-334`, called at `:266` and `:430`) — Verify: test asserts `InvalidConfig` and zero transport calls.
- **R5.** A rule MUST carry a non-empty `replicationRuleName` and a `destinationBucketId`, and more than two source rules MUST be rejected locally. This validation remains unverified live (blazer silent: the direct path does no per-rule validation; only the helper caps at two rules, `b2/replication.go:208-210`); the service enforces the same limits — Verify: table test over missing name, missing destination and three rules.
- **R6.** A partial update (only one side supplied) MUST merge the unsupplied side from the bucket's current configuration and send both sides; supplying both sides replaces both with no merge (blazer `b2/baseline.go:336-368`, `b2/b2.go:371-388`). The current configuration is obtained by re-reading the bucket through `b2_list_buckets` (recommendation, blazer silent, unverified live: blazer uses the handle's cached state), and the merged update SHOULD pass the read `revision` as `ifRevisionIs` — Verify: mock returns an existing configuration and the test asserts the sent body contains the preserved side byte-for-byte.
- **R7.** If the current configuration is hidden (`isClientAuthorizedToRead: false`) or the read fails, a partial update MUST fail with a typed `ReplicationUnreadable` error and MUST NOT send `b2_update_bucket`; read failures retain the original error as a source, and a hidden configuration is never replaced from a partial input (blazer `b2/baseline.go:433-436`, `docs/b2-contracts.md:61-63`). An update with `replication_configuration` of `None` MUST still succeed against an unreadable configuration and leave it untouched (`b2/b2.go:345-348`) — Verify: mock returns the hidden envelope and the test asserts zero update calls; a second test with `None` asserts the update proceeds.
- **R8.** `list`/`get` MUST parse `replicationConfiguration` (including the envelope), disabled rules and rules whose `priority` is absent (decoded as 0, as in blazer `b2types.go:611`), and MUST expose a hidden configuration as distinct from an absent one; an authorized `null` value or absent envelope means no configuration and permits first-time setup (blazer `base/base.go:975-985`) — Verify: parse test with a disabled rule, a missing priority, a hidden envelope and a `null`-sides envelope.

## Design

`src/buckets/replication.rs` defines constructible, documented non-exhaustive types. A rule
constructor takes a name and destination ID, defaults to enabled with priority 128, an empty
prefix and `includeExistingFiles = false`, and exposes setters for the remaining fields. Source,
destination and configuration types also have constructors. Existing raw response and create
fields remain usable, with typed accessors and setters layered on top. A typed response distinguishes
absent, hidden and visible configurations.

Partial updates re-read the bucket with `b2_list_buckets` filtered by bucket ID, merge the omitted
side, and use the observed revision when the caller has not supplied one. An authorized null or absent
configuration is an empty starting point; only `isClientAuthorizedToRead: false` or a read error is
unreadable. A pure merge function and the public operation both have offline tests.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Offline unit-testable | R1-R8 via the mock transport |
| Async, shared session | `bucket-crud` executor path |
| Unset keeps, empty rejected | R3, R4 |
| Partial update safety | R6, R7 |
| No key provisioning | Out of scope; key IDs are inputs |

## Open questions from the intent

- Partial update preservation: decided, merge from the bucket's read configuration and fail with `ReplicationUnreadable` when hidden; re-reading fresh is a recommendation (blazer merges cached state). (R6, R7)

## Areas of concern

1. The read-merge-write is not atomic: another writer can change the bucket between read and write. Owner: Applied AI; use `if_revision_is` from `bucket-crud` R7 on the merged update.
2. Wrong key IDs are accepted by the SDK and fail at the service or silently stop replication. Owner: caller; documented, and the helper's key table is cross-referenced.
