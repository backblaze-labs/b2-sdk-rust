---
type: Plan
title: "Bucket lifecycle rules"
description: "Build steps and green condition for bucket-lifecycle."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-lifecycle/spec.md
---
# Plan: Bucket lifecycle rules (from intent.md and spec.md)

Wave: 3. Depends on: foundation (Wave 0) — core-types, transport-auth, errors-retries.
Also depends on: bucket-crud (Wave 1).

## Files that change
- `src/buckets/lifecycle.rs`: `LifecycleRule` (`#[non_exhaustive]`, `Option<u32>` day counts, retains unknown JSON members), pure validator in `build()`
- `src/buckets/` (`BucketCreate`, `BucketUpdate`): preserve existing raw lifecycle fields and add typed setters
- `src/types/`: a typed lifecycle accessor that keeps the original raw response list and a known-field snapshot
- Tests: `tests/buckets_lifecycle.rs`
- Fixtures: `tests/fixtures/v4/` entries `lifecycle_rules.json` (verbatim, with `null`, absent and numeric counts), `lifecycle_rules_extra_member.json`, `bad_request_lifecycle.json`
- Demo stub: `../rust-sdk-demo/src/capabilities/bucket_lifecycle.rs`
- Changie fragment: `.changes/unreleased/`

## Order of work
1. Define `LifecycleRule`: `fileNamePrefix` always serialized; `daysFromUploadingToHiding`, `daysFromHidingToDeleting`, `daysFromStartingToCancelingUnfinishedLargeFiles` omitted when unset, never `null` (R1). Fixture round-trip test first.
2. Parse responses, treating `null` or absent counts as `None` (R6).
3. Send `lifecycleRules` on create (R2); on update `None` omits and `Some(vec![])` sends `[]` (R3, R4).
4. Run the validator first in `create()` and `update()`, before the create existence lookup: all counts unset or any count of zero gives `InvalidConfig` with zero transport calls (R5).
5. Preserve order and count of rules with no dedupe or reordering, including repeated prefixes (R7).
6. Retain unknown rule members in `LifecycleRule` and compare the complete typed list against the parsed snapshot: re-send original raw values when unchanged, and encode only known fields after any list or rule change (R9).
7. Surface service errors via `b2_code()` (R8).
8. Fill the demo stub, add the changie fragment, run `make verify`.

## Risks
- Spec concern 1: lifecycle deletion is irreversible; docs warn and call out the empty-prefix (whole bucket) case.
- Spec concern 2: lost update between concurrent read-modify-write; use `if_revision_is` (`bucket-crud` R7).
- R9 is subtle: unknown-member retention must apply only to an unchanged list. A zero count is indistinguishable from unset in blazer's wire type, so the validator rejects it explicitly. The simulator does not enforce lifecycle.

## Done — green condition (ALL hold before the next feature)
- `make verify` is green; paste output.
- These tests pass and each FAILS when reverted: `bucket_lifecycle_r1_serde_roundtrip_unset_counts_absent`, `bucket_lifecycle_r2_create_sends_rules`, `bucket_lifecycle_r3_none_omits_key`, `bucket_lifecycle_r4_empty_vec_sends_empty_array`, `bucket_lifecycle_r5_invalid_counts_rejected_no_calls`, `bucket_lifecycle_r6_parses_null_absent_numeric`, `bucket_lifecycle_r7_order_and_count_preserved`, `bucket_lifecycle_r8_service_error_code`, `bucket_lifecycle_r9_unknown_member_preserved_on_unchanged_update`.
- A `.changes/unreleased` changie fragment is added.
- The demo stub ../rust-sdk-demo/src/capabilities/bucket_lifecycle.rs is filled and `cargo run` (simulator) reports `bucket-lifecycle` as PASS (not PENDING).
If not green after 3 attempts: file an issue "bucket-lifecycle: <blocker>", mark the demo stub Skipped with the issue link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/bucket_lifecycle.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("bucket-lifecycle")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `bucket-lifecycle` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.

## Public API and test boundaries

Preserve the current raw `Vec<Value>` request and response fields. A constructible
`LifecycleRule` exposes known fields through builders and setters. `Bucket::typed_lifecycle_rules`
returns a collection with both the original raw list and a known-field snapshot; typed update
helpers compare the entire current list to the snapshot. Unchanged lists retain future fields;
modified lists serialize only known fields. Tests cover both cases, list additions/removals and
empty versus absent updates. Raw-field callers control raw JSON themselves.

The full list is validated before `create` performs its existence lookup or `update` sends. Add an
invalid create case where a same-name bucket already exists and assert zero calls. The service owns
its 100-rule limit; local validation only covers the stated day counts. Tests derive wire expectations
from the B2 lifecycle documentation and fixtures, and verify service errors separately from local
validation. The lifecycle warning for an empty prefix belongs in the public type and setter rustdoc.
