---
type: Plan
title: "Bucket create, list, update and delete"
description: "Build steps and green condition for bucket-crud."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-crud/spec.md
---
# Plan: Bucket create, list, update and delete (from intent.md and spec.md)

Wave: 1. Depends on: foundation (Wave 0) — core-types, transport-auth, errors-retries.

## Files that change
- `src/buckets/` (spec Design; ARCHITECTURE.md lists `src/buckets.rs`, which becomes `src/buckets/mod.rs`): `BucketsClient`, `Bucket`, `BucketCreate`, `BucketUpdate`, `BucketFilter`
- `src/client.rs`: `Client::buckets()` accessor
- `src/types/`: bucket wire request/response structs (`#[non_exhaustive]`), extensible `BucketType`, `BucketId` use
- Tests: `tests/buckets_crud.rs`
- Fixtures: `tests/fixtures/v4/` entries `create_bucket.json`, `list_buckets_snapshot.json`, `list_buckets_full_settings.json`, `update_bucket_conflict.json`, `delete_bucket_non_empty.json` (verbatim v4 shapes, not invented)
- Demo stub: `../rust-sdk-demo/src/capabilities/bucket_crud.rs`
- Changie fragment: `.changes/unreleased/`

## Order of work
1. Add bucket wire types to `src/types/` and the extensible `BucketType` with a catch-all variant (R1, R3). Write the serde fixture tests first (red), then the types.
2. Add `BucketCreate`, `BucketUpdate` (all `Option<T>`, `skip_serializing_if = "Option::is_none"`) and `BucketFilter` (R1, R5, R6). Table test: single-field update serializes exactly that field plus `accountId` and `bucketId`; `None` yields no key and `Some(vec![])` yields `"corsRules":[]`.
3. Implement `list` over the shared executor, with `accountId` from the session and key-scope handling: one restricted bucket sends its `bucketId`, several issue one request per allowed ID and merge, never an unfiltered request for a restricted key (R3, R9, R10).
4. Implement `get(name)` via `b2_list_buckets` with `bucketName` plus an exact-name check, returning typed `NotFound` otherwise (R4).
5. Implement `create`: list by name first, return the hit with `existed = true` and send no create or update; otherwise create and return `existed = false`; a `duplicate_bucket_name` 409 is surfaced and not retried (R1, R2).
6. Implement `update(bucket_id, BucketUpdate)` with optional `if_revision_is` -> `ifRevisionIs`; 409 `conflict` maps to `Error::is_conflict()` and is not retried (R5, R6, R7).
7. Implement `delete(bucket_id)`, preserving `cannot_delete_non_empty_bucket` via `b2_code()` (R8).
8. Barrier test reusing the transport-auth refresh harness: one authorize across a bucket call that gets `expired_auth_token` (R9).
9. Wire `Client::buckets()`, fill the demo stub, add the changie fragment, run `make verify`.

## Risks
- Spec concern 1: idempotent `create` hides a settings mismatch. Mitigated by returning `existed` (R2); document it on the method.
- Spec concern 2: keep versus clear serialization is the likeliest silent-data-loss bug. Gate with R5/R6 tests and a surviving-mutant check on the `skip_serializing_if` condition.
- Spec concern 3: `delete` is destructive and irreversible; no confirmation in the SDK, documented in method docs.
- Conflict is HTTP 409 `conflict`, not 412; do not retry it. Do not copy v2/v3 shapes (fixtures are the guardrail).

## Done — green condition (ALL hold before the next feature)
- `make verify` is green; paste output.
- These tests pass and each FAILS when reverted: `bucket_crud_r1_create_body_and_bucket_id`, `bucket_crud_r2_existing_name_skips_create_and_update`, `bucket_crud_r2_missing_name_lists_then_creates`, `bucket_crud_r3_parses_snapshot_and_full_settings`, `bucket_crud_r4_get_not_found_empty_and_other_name`, `bucket_crud_r5_single_field_update_table`, `bucket_crud_r6_none_omits_some_empty_clears`, `bucket_crud_r7_conflict_409_not_retried`, `bucket_crud_r8_delete_preserves_b2_code`, `bucket_crud_r9_one_authorize_on_expired_token`, `bucket_crud_r10_restricted_key_lists_per_allowed_bucket` (the spec's "— Verify:" lines name these checks; confirm each fails when its R is reverted).
- A `.changes/unreleased` changie fragment is added.
- The demo stub ../rust-sdk-demo/src/capabilities/bucket_crud.rs is filled and `cargo run` (simulator) reports `bucket-crud` as PASS (not PENDING).
If not green after 3 attempts: file an issue "bucket-crud: <blocker>", mark the demo stub Skipped with the issue link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/bucket_crud.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("bucket-crud")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `bucket-crud` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
