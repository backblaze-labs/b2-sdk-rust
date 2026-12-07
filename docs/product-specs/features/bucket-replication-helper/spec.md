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

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: repeated setup left one source rule and the expected mapping in
separate readbacks. Exact call counts, mapping-only repair and payload delivery remain unverified
live.
[Demo evidence](../../live-verification.md#bucket-settings-and-keys).

## What it does
Reads both buckets' current configurations, adds one source rule and one destination key mapping (rules matched by name), preserves every other rule and mapping, updates the destination bucket first and the source bucket second, and is idempotent: an identical enabled rule and mapping already in place cause no update, and a rule present with a missing mapping causes a destination-only repair (blazer `b2/replication.go:194-208`). It returns the resulting configuration. A fresh read verified persistence in the live demo. `replication_status` returns the source bucket's rules, including disabled ones.

## What it does not do
Does not create application keys or validate their permissions or that they belong to the right accounts. Does not scan objects or report live per-file replication progress. Does not rotate or remove keys and does not delete rules. Does not make the two updates atomic. Does not support more than two source rules.

## Limits & caveats
The source and destination must be distinct buckets. A source holds at most two rules, so adding a third is rejected locally. The two updates are non-atomic and ordered destination-first, so a failure of the second leaves the destination changed. Both configurations must be readable or the helper errors rather than guessing (blazer `b2/replication.go:178-180`). Priority is 1 through 2147483647; the first rule defaults to 128, later rules to five above the highest existing priority, capped at 2147483647 (`b2/replication.go:20-27,238-253`). An empty configuration is never sent (see `bucket-replication-config`).

Sources: Core SDKs page §9 (defaults); the Blazer usage guide ("Work with buckets" and the matching
reference rows); the B2 Native API v4 bucket endpoints. Where the usage guide and the Core SDKs page
disagree, the Core SDKs page wins. Wire shapes and behavior were verified against blazer
(`internal/b2types/b2types.go`, `b2/baseline.go`, `b2/replication.go`, `docs/b2-contracts.md`; path:line cited per
requirement); Rust-specific choices are verified as described by each requirement.

## Requirements

- **R1.** `setup_replication(source, destination, source_key_id, destination_key_id, options)` MUST read both buckets' current configurations before writing anything — Verify: mock transport records call order and the test asserts both list reads precede any update.
- **R2.** The helper MUST add the new rule to the source's existing rules and MUST preserve every other rule unchanged. If a rule with the same name already exists with identical destination, prefix, include-existing and priority (when given) and is enabled, the helper MUST NOT add a duplicate and MUST NOT update the source; if the same-name rule differs in any option or is disabled, it MUST fail with `InvalidConfig` and send nothing (blazer `b2/replication.go:194-208`) — Verify: test with two existing rules asserts the other rule is intact; an identical-rule case asserts no source update; a differing same-name case asserts `InvalidConfig` and zero updates.
- **R3.** The helper MUST add the `sourceKeyId -> destinationKeyId` entry to the destination's existing `sourceToDestinationKeyMapping` and MUST preserve the other entries. If the destination already maps that source key to a different destination key, or the source already uses a different `sourceApplicationKeyId`, it MUST fail with `InvalidConfig` and send nothing (blazer `b2/replication.go:181-192`); the source key ID is set only when the source has none (`:265-267`) — Verify: test asserts all prior mapping entries remain in the update body and that both conflict cases send zero updates.
- **R4.** The helper MUST update the destination bucket before the source bucket — Verify: call-order assertion on the two `b2_update_bucket` requests.
- **R5.** If the source update fails after the destination update succeeded, the helper MUST return an error that identifies the partial state, states that retrying with the same key IDs and options completes setup, and MUST NOT silently retry the destination or roll back (blazer `b2/replication.go:140-142,226-229`) — Verify: mock fails the second update and the test asserts the error variant names the destination as already updated and the call count is two; a retry against the resulting state asserts the source is updated and the run succeeds.
- **R6.** Source and destination bucket IDs MUST differ, both key IDs MUST be non-empty, a priority outside 1 through 2147483647 MUST be rejected, and the source MUST end with at most two rules; adding a rule to a source that already has two MUST fail; all fail locally with `InvalidConfig` (blazer `b2/replication.go:20-27,143-165,208-210`) — Verify: tests with equal IDs, an empty key ID, priority 0 and 2147483648, and a third rule assert `InvalidConfig` and zero updates.
- **R7.** Rule options MUST map to `replicationRuleName`, `priority`, `fileNamePrefix` and `includeExistingFiles`; the new rule is `isEnabled: true`; the default rule name is `replicate-<destinationBucketId>-<first 4 bytes of SHA-1(fileNamePrefix) as 8 lowercase hex chars>` (blazer `b2/replication.go:233-236`); the default priority is 128 for the first rule and otherwise five above the highest existing priority, capped at 2147483647 (`:238-253`) — Verify: unit test on the option-to-rule mapping, the default name for an empty prefix (`replicate-<id>-da39a3ee`) and the priority defaults.
- **R8.** `replication_status(bucket)` MUST return all configured source rules including `isEnabled: false`, an empty list when no configuration exists, and an error if the configuration is hidden or cannot be read (blazer `b2/replication.go:93-116`); it needs `listBuckets` and `readBucketReplications` — Verify: fixture with a disabled rule, a hidden-envelope fixture and a mock `unauthorized` read.
- **R9.** The helper MUST NOT call `b2_create_key` or any key endpoint — Verify: transport mock panics on any `b2_*_key` call and the test passes.
- **R10.** The helper MUST read both buckets through `b2_list_buckets` (`get`) and MUST rely on the replication-config merge and envelope rules in `bucket-replication-config` R6-R8 — Verify: covered by those requirements' tests plus R1 above.

## Design

`src/buckets/replication_helper.rs` provides `setup_replication` as an `async fn` receiving the source and destination `BucketsClient` contexts and their bucket IDs, plus both key IDs and rule options; it returns both resulting configurations in `ReplicationSetup`. `replication_status` receives a `BucketsClient` and bucket ID. The contexts may use different accounts. Each write uses the revision from the helper's initial read so an intervening change produces a conflict rather than being lost. The merge is a pure function over `ReplicationConfiguration` values from `bucket-replication-config` and is the main unit-test target (names, priority and conflict rules mirror blazer `b2/replication.go`); the async part only reads, calls the pure merge, and writes. Sequential awaits enforce the destination-first order; there is no concurrency between the two updates.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Offline unit-testable | R1-R10 via the mock transport and a pure merge function |
| Async, shared session | `bucket-crud` executor path per client |
| No key provisioning | R9 |
| Settings not discarded | R2, R3 |
| Non-atomic ordering stated | R4, R5 |

## Open questions from the intent

- Partial-failure policy: decided, report and do not roll back; setup is idempotent so retry completes it. (R2, R5)

## Areas of concern

1. Partial state after a source failure can leave a destination ready for a mapping that no source uses; harmless but must be visible. Owner: Applied AI; covered by R5.
2. Wrong or under-privileged keys are not detected, so replication can silently not run. Owner: caller; the key table in the docs is the mitigation.
3. Concurrent calls on the same bucket race on read-merge-write; use `if_revision_is` where supported. Owner: Applied AI.
