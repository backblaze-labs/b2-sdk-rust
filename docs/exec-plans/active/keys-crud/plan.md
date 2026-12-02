---
type: Plan
title: "Application keys: create, list, delete"
description: "Files, order of work and green condition for key create/list/delete, one-time secret handling and lifetime validation."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/keys-crud/spec.md
---

# Plan: Application keys: create, list, delete (from intent.md and spec.md)
Wave: 1. Depends on: foundation (Wave 0).

## Files that change
- `src/keys.rs` (`Keys` handle, `CreateKeyOptions` builder, create/list/delete, `Key` and created-key types)
- `src/listing.rs` (reuse or extend the shared page-loop helper for `b2_list_keys`; the `files-list` plan owns the helper, keep this to a thin cursor adapter)
- `src/client.rs` (only if the `client.keys()` accessor is not already present)
- `src/types/` (only for `KeyId` or wire structs missing from `core-types`; do not duplicate existing ones)
- `tests/keys.rs`
- `tests/fixtures/v4/` (verbatim `b2_create_key`, `b2_list_keys`, `b2_delete_key` responses; legacy v3 create shape)
- `../rust-sdk-demo/src/capabilities/keys_crud.rs`
- `.changes/unreleased/` (changie fragment)

## Order of work
1. Add the verbatim fixtures and a failing `create_sends_expected_body` against the mock transport (R1).
2. Implement wire types: created-key type carrying the redacting secret wrapper, listed-key type with no secret field, `expirationTimestamp` null/absent/0 to `None` and millis to UTC instant (R2, R9). Tests: `list_has_no_secret_field`, `expiry_maps_null_and_millis`.
3. Implement `CreateKeyOptions::build` lifetime validation: `None`/zero omit the field, 1s up to under 1000 days sent as truncated whole seconds, sub-second positive and 1000 days or more (including `Duration::MAX`, no overflow) rejected before any request (R4, R5). Tests: `lifetime_valid_bounds`, `lifetime_invalid_sends_nothing`.
4. Reject `namePrefix` without a bucket scope locally (R11). Test: `prefix_without_bucket_rejected_sends_nothing`.
5. Implement `Keys::create` posting `b2_create_key` to `/b2api/v3/` for no scope or one bucket (v4 for multi-bucket is wired by `keys-multi-bucket`) (R1).
6. Seed a marker secret and assert zero occurrences in `{:?}`, `{}` and every error variant (R3). Test: `created_key_secret_canary`.
7. Implement `Keys::list(page_size: Option<u32>)` as a lazy `Stream`: `maxKeyCount`, `startApplicationKeyId`, follow `nextApplicationKeyId`, stop only on null or empty, default 1,000, clamp to 10,000, `Some(0)` rejected locally; yield the final batch even with a null cursor (R6, R7). Tests: `list_follows_cursor_until_null` (three pages, short middle page), `list_yields_final_batch`.
8. Implement `Keys::delete(KeyId)` returning the deleted key metadata; unknown key surfaces a classified not-found (R8). Test: `delete_by_id_and_not_found`.
9. Add compile-time `assert_send` test inside `tokio::spawn`; mark public types `#[non_exhaustive]` (R10).
10. Rustdoc on every public item; add the changie fragment; fill the demo stub.

- **Simulator endpoint work:** Implement `b2_create_key`, `b2_list_keys`, and `b2_delete_key` in `src/transport/simulator.rs` with deterministic IDs and synthetic secrets. Store key metadata separately from the one-time create secret; list/delete must never return that secret. Preserve optional scope, prefix, capabilities and expiry; paginate in stable ID order with `startApplicationKeyId`, `maxKeyCount` and `nextApplicationKeyId`. Validate bucket IDs and malformed requests before mutation; delete exactly the requested key and return a classified error for an unknown ID. The simulator's existing fixed-token/no-capability-enforcement limitation remains explicit; do not imply real key authorization is tested.
- Write failing offline tests for create/list/delete, one-time secret handling, multiple pages, absent IDs and rejected operations leaving state unchanged. Enable the existing client demo checks in simulator mode and verify each result. Sources: [create](https://www.backblaze.com/apidocs/b2-create-key), [list](https://www.backblaze.com/apidocs/b2-list-keys), [delete](https://www.backblaze.com/apidocs/b2-delete-key), and this capability's R1–R11.

## Risks
- Spec Area of concern 1: off-by-one at the lifetime bounds (exactly 1s, exactly 1000 days, `1000 days - 1ns` sent as 86399999). Keep the boundary cases in R4/R5 tests; do not loosen them.
- Spec Area of concern 2: secret leakage through `Debug`/`Display`/error formatting is a security boundary. The canary test (R3) must cover every error variant; never log the secret in tracing either.
- Pagination dropping the last page when the final cursor is null (R7).

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `create_sends_expected_body`, `list_has_no_secret_field`, `created_key_secret_canary`, `lifetime_valid_bounds`, `lifetime_invalid_sends_nothing`, `list_follows_cursor_until_null`, `list_yields_final_batch`, `delete_by_id_and_not_found`, `expiry_maps_null_and_millis`, `prefix_without_bucket_rejected_sends_nothing`, plus the R10 `assert_send` test.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/keys_crud.rs` filled; `cargo run` (simulator) reports `keys-crud` PASS (not PENDING).


## If the green condition fails

If not green after 3 attempts: file issue "keys-crud: <blocker>", mark the stub Skipped with the issue link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/keys_crud.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("keys-crud")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `keys-crud` with
**every** subcheck `PASS` (not a single stub flip). The existing `MockTransport` unit tests remain required alongside this simulator-backed demo.
