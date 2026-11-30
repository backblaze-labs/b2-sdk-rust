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
- `src/buckets/` (`BucketCreate`, `BucketUpdate`): add `lifecycle_rules: Option<Vec<LifecycleRule>>`
- `src/types/`: `lifecycleRules` response parsing
- Tests: `tests/buckets_lifecycle.rs`
- Fixtures: `tests/fixtures/v4/` entries `lifecycle_rules.json` (verbatim, with `null`, absent and numeric counts), `lifecycle_rules_extra_member.json`, `bad_request_lifecycle.json`
- Demo stub: `../rust-sdk-demo/src/capabilities/bucket_lifecycle.rs`
- Changie fragment: `.changes/unreleased/`

## Order of work
1. Define `LifecycleRule`: `fileNamePrefix` always serialized; `daysFromUploadingToHiding`, `daysFromHidingToDeleting`, `daysFromStartingToCancelingUnfinishedLargeFiles` omitted when unset, never `null` (R1). Fixture round-trip test first.
2. Parse responses, treating `null` or absent counts as `None` (R6).
3. Send `lifecycleRules` on create (R2); on update `None` omits and `Some(vec![])` sends `[]` (R3, R4).
4. Add the validator in `build()`: all counts unset or any count of zero gives `InvalidConfig` with zero transport calls (R5).
5. Preserve order and count of rules with no dedupe or reordering, including repeated prefixes (R7).
6. Retain unknown rule members in `LifecycleRule` and re-send them for an unchanged list; a changed list is re-encoded from known fields only (R9).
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
