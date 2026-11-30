---
type: Spec
title: "Bucket replication helper (merge rule and key mapping)"
description: "Numbered requirements and design for the merge-safe replication setup helper."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-replication-helper/intent.md
---

# Spec: Bucket replication helper (merge rule and key mapping)
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `bucket.replication_helper`.

## What it does
Reads both buckets' current configurations, adds or replaces one source rule (matched by rule name) and one destination key mapping, preserves every other rule and mapping, updates the destination bucket first and the source bucket second, and returns the resulting configuration. `replication_status` returns the source bucket's rules, including disabled ones.

## What it does not do
Does not create application keys or validate their permissions or that they belong to the right accounts. Does not scan objects or report live per-file replication progress. Does not rotate or remove keys and does not delete rules. Does not make the two updates atomic. Does not support more than two source rules.

## Limits & caveats
The source and destination must be distinct buckets. A source holds at most two rules, so adding a third is rejected locally. The two updates are non-atomic and ordered destination-first, so a failure of the second leaves the destination changed. Both configurations must be readable or the helper errors rather than guessing. An empty configuration is never sent (see `bucket-replication-config`).

Sources: Core SDKs page §9 (defaults); the Blazer usage guide ("Work with buckets" and the matching
reference rows); the B2 Native API v4 bucket endpoints. Where the usage guide and the Core SDKs page
disagree, the Core SDKs page wins.

## Requirements

- **R1.** `setup_replication(source, destination, source_key_id, destination_key_id, options)` MUST read both buckets' current configurations before writing anything — Verify: mock transport records call order and the test asserts both list reads precede any update.
- **R2.** The helper MUST add the new rule to the source's existing rules and MUST preserve every other rule unchanged; a rule with the same name MUST be replaced, not duplicated — Verify: test with two existing rules asserts the sent set has the other rule intact and one entry for the replaced name.
- **R3.** The helper MUST add the `sourceKeyId -> destinationKeyId` entry to the destination's existing `sourceToDestinationKeyMapping` and MUST preserve the other entries — Verify: test asserts all prior mapping entries remain in the update body.
- **R4.** The helper MUST update the destination bucket before the source bucket — Verify: call-order assertion on the two `b2_update_bucket` requests.
- **R5.** If the source update fails after the destination update succeeded, the helper MUST return an error that identifies the partial state and MUST NOT silently retry the destination or roll back — Verify: mock fails the second update and the test asserts the error variant names the destination as already updated and the call count is two.
- **R6.** Source and destination bucket IDs MUST differ and the source MUST end with at most two rules; violations MUST fail locally with `InvalidConfig` — Verify: test with equal IDs and with a third rule asserts `InvalidConfig` and zero updates.
- **R7.** Rule options MUST map to `replicationRuleName`, `priority`, `fileNamePrefix` and `includeExistingFiles`, and a default rule name MUST be generated deterministically if none is given — Verify: unit test on the option-to-rule mapping and the default name.
- **R8.** `replication_status(bucket)` MUST return all configured rules including `isEnabled: false`, and MUST return an error if the configuration cannot be read — Verify: fixture with a disabled rule and a mock `unauthorized` read.
- **R9.** The helper MUST NOT call `b2_create_key` or any key endpoint — Verify: transport mock panics on any `b2_*_key` call and the test passes.

## Design

`src/buckets/replication_helper.rs` provides `setup_replication` and `replication_status` as `async fn`s taking two `Bucket` handles (each backed by its own `Client`, so cross-account works). The merge is a pure function over `ReplicationConfiguration` values from `bucket-replication-config` and is the main unit-test target; the async part only reads, calls the pure merge, and writes. Sequential awaits enforce the destination-first order; there is no concurrency between the two updates.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Offline unit-testable | R1-R9 via the mock transport and a pure merge function |
| Async, shared session | `bucket-crud` executor path per client |
| No key provisioning | R9 |
| Settings not discarded | R2, R3 |
| Non-atomic ordering stated | R4, R5 |

## Open questions from the intent

- Partial-failure policy: resolved, report and do not roll back. (R5)

## Areas of concern

1. Partial state after a source failure can leave a destination ready for a mapping that no source uses; harmless but must be visible. Owner: Applied AI; covered by R5.
2. Wrong or under-privileged keys are not detected, so replication can silently not run. Owner: caller; the key table in the docs is the mitigation.
3. Concurrent calls on the same bucket race on read-merge-write; use `if_revision_is` where supported. Owner: Applied AI.
