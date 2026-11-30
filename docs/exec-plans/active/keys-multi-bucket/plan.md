---
type: Plan
title: "Application keys scoped to multiple buckets"
description: "Files, order of work and green condition for the bucket scope on key creation and its wire encoding."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/keys-multi-bucket/spec.md
---

# Plan: Application keys scoped to multiple buckets (from intent.md and spec.md)
Wave: 1. Depends on: foundation (Wave 0), keys-crud.

## Files that change
- `src/keys.rs` (`bucket_ids: Option<Vec<BucketId>>` on `CreateKeyOptions`, scope validation, wire encoder, endpoint-version choice, response scope deserializer)
- `src/types/` (only if `BucketId` needs a trait the scope code requires; do not redefine it)
- `tests/keys_multi_bucket.rs` (and a `trybuild` compile-fail case under `tests/ui/` if `trybuild` is not yet a dev-dependency, add it)
- `tests/fixtures/v4/` (verbatim v4 `bucketIds` create/list responses and the legacy single `bucketId` shape)
- `../rust-sdk-demo/src/capabilities/keys_multi_bucket.rs`
- `.changes/unreleased/` (changie fragment)

## Order of work
1. Add fixtures (v4 `bucketIds`, legacy `bucketId`) and failing tests for the wire encoding (R1, R2, R5).
2. Implement the pure encoder: `None` omits both fields (v3), one ID emits `bucketId` (v3), two or more emit `bucketIds` and select `/b2api/v4/` (R1, R2, R5). Tests: `multi_ids_send_bucket_ids_array`, `single_id_downgrades_to_bucket_id`, `no_scope_is_account_wide`.
3. Validate in the options builder before any transport call: `Some(vec![])` rejected (R3), any empty-string ID rejected for `["a", ""]` and `[""]` (R4), duplicates rejected not deduplicated (R6). Tests: `empty_scope_rejected_sends_nothing`, `empty_id_rejected_sends_nothing`, `duplicate_ids_rejected`.
4. Custom deserializer for created and listed keys: non-empty `bucketIds` wins, else non-empty `bucketId` becomes a one-element list, else empty (R7). Test: `scope_parses_both_wire_shapes`.
5. `trybuild` compile-fail test: a plain string where `BucketId` is required does not type-check (R8).
6. Confirm `Bucket`-level helpers do not accept a bucket list (a handle implies its own ID); add rustdoc noting multi-bucket keys work only against native API v4.
7. Add the changie fragment; fill the demo stub.

## Risks
- Spec Area of concern 1: silently widening access. `None` (account-wide) and `Some(vec![])` (rejected) must stay distinct; keep R3 and R5 tests as separate cases and never collapse the type to `Vec`.
- Spec Area of concern 2: the single-ID downgrade (`bucketId` on v3, not a one-element `bucketIds`) must not drift from the expected wire form; assert the exact body and path in R1 and R2.
- Interaction with `keys-crud` R11 (`namePrefix` needs a non-empty scope): do not regress it.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `multi_ids_send_bucket_ids_array`, `single_id_downgrades_to_bucket_id`, `empty_scope_rejected_sends_nothing`, `empty_id_rejected_sends_nothing`, `no_scope_is_account_wide`, `duplicate_ids_rejected`, `scope_parses_both_wire_shapes`, and the R8 `trybuild` compile-fail test.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/keys_multi_bucket.rs` filled; `cargo run` (simulator) reports `keys-multi-bucket` PASS (not PENDING).

If not green after 3 attempts: file issue "keys-multi-bucket: <blocker>", mark the stub Skipped with the issue link, continue.

## Simulator support (overrides the demo clause above)

The B2 endpoint(s) this capability uses return `501 unsupported_operation` in the in-crate simulator
(`client-simulator`), so a simulator-backed demo `PASS` is **not reachable**. The green condition for this
capability is therefore satisfied by the **unit tests above (MockTransport scripts the responses) + `make
verify`**. The demo stub `../rust-sdk-demo/src/capabilities/<mod>.rs` is implemented but returns
`Skipped("simulator does not implement this endpoint — covered by unit tests; run live to exercise end to end")`,
**not** `PASS` and **not** `PENDING`. A live (`B2_DEMO_MODE=live`) run exercises it end to end.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/keys_multi_bucket.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("keys-multi-bucket")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `keys-multi-bucket` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
