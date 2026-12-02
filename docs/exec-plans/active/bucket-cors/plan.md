---
type: Plan
title: "Bucket CORS rules"
description: "Build steps and green condition for bucket-cors."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-cors/spec.md
---
# Plan: Bucket CORS rules (from intent.md and spec.md)

Wave: 3. Depends on: foundation (Wave 0) — core-types, transport-auth, errors-retries.
Also depends on: bucket-crud (Wave 1) for the create/update envelope.

## Files that change
- `src/buckets/cors.rs`: `CorsRule` (`#[non_exhaustive]`, builder-style constructor), `CorsOperation` (extensible enum with catch-all `Other(..)`), pure validation of each complete rule list before any create or update request
- `src/buckets/` (`BucketCreate`, `BucketUpdate`): preserve the existing raw `cors_rules: Option<Vec<Value>>` fields and add typed setters
- `src/types/`: a typed accessor over the existing raw `corsRules` response field, preserving unknown members
- Tests: `tests/buckets_cors.rs`
- Fixtures: `tests/fixtures/v4/` entries `cors_rules.json` (verbatim `corsRules`), `list_buckets_cors_unknown_operation.json`, `bad_request_cors.json`
- Demo stub: `../rust-sdk-demo/src/capabilities/bucket_cors.rs`
- Changie fragment: `.changes/unreleased/`

## Order of work
1. Define `CorsRule` and `CorsOperation` with the v4 keys `corsRuleName`, `allowedOrigins`, `allowedOperations`, `allowedHeaders`, `exposeHeaders`, `maxAgeSeconds`; empty lists and unset `maxAgeSeconds` omitted on serialization; `maxAgeSeconds` is `Option<u32>` and is required on writes (R1, R7). Fixture round-trip test first.
2. Add a typed setter that populates the existing `BucketCreate::cors_rules` field and send it on `b2_create_bucket` (R2).
3. Use the existing raw `BucketUpdate::cors_rules` field and a typed setter with the `bucket-crud` keep/clear rule: `None` omits, `Some(vec![])` sends `"corsRules":[]` (R3, R4).
4. Run the pure validator first in `create()` and `update()`, before create’s existence lookup: reject empty name, empty `allowedOrigins`, empty `allowedOperations`, missing max age and duplicate names with `InvalidConfig` and zero transport calls; do not validate origin or operation strings (R5).
5. Parse `corsRules` on `list`/`get`, mapping unknown operations to `Other(..)` (R6).
6. Assert a service `bad_request` surfaces `b2_code()` and message unchanged (R8).
7. Fill the demo stub, add the changie fragment, run `make verify`.

## Risks
- Spec concern 1: rules replace the whole list, so a read-modify-write race can drop a rule. Mitigated by `if_revision_is` (`bucket-crud` R7); document read-first.
- Spec concern 2: permissive `allowedOrigins` (`*`) is a caller choice the SDK does not block; document it.
- The simulator does not enforce CORS; tests prove serialization only. The closed operation list is not in blazer, so the catch-all variant is mandatory.

## Done — green condition (ALL hold before the next feature)
- `make verify` is green; paste output.
- These tests pass and each FAILS when reverted: `bucket_cors_r1_serde_roundtrip_v4_fixture`, `bucket_cors_r2_create_sends_rules`, `bucket_cors_r3_none_omits_key`, `bucket_cors_r4_empty_vec_sends_empty_array`, `bucket_cors_r5_invalid_rules_rejected_no_calls`, `bucket_cors_r6_unknown_operation_maps_other`, `bucket_cors_r7_max_age_option_u32`, `bucket_cors_r8_service_error_unchanged`.
- A `.changes/unreleased` changie fragment is added.
- The demo stub ../rust-sdk-demo/src/capabilities/bucket_cors.rs is filled and `cargo run` (simulator) reports `bucket-cors` as PASS (not PENDING).
If not green after 3 attempts: file an issue "bucket-cors: <blocker>", mark the demo stub Skipped with the issue link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/bucket_cors.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("bucket-cors")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `bucket-cors` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.

## Public API and test boundaries

Keep raw request and response fields source-compatible. Document `CorsRule::new`, typed
`with_cors_rules` setters and `Bucket::typed_cors_rules`, with a compiling rustdoc example showing
keep (`None`), clear (`Some(empty)`), invalid rules and `CorsOperation::Other`. Typed parsing retains
unknown rule members. The service requires `maxAgeSeconds`; missing ages are rejected locally on
writes, and `Some(0)` stays present on the wire. The service owns the upper age and list limits.

| Test | Catches | Does not cover | Expected-value source |
| --- | --- | --- | --- |
| `bucket_cors_r1_serde_roundtrip_v4_fixture` | Wire names and optional fields | Service enforcement | v4 CORS docs |
| `bucket_cors_r2_create_sends_rules` | Create request rules | Update semantics | R2 |
| `bucket_cors_r3_none_omits_key` | Keep on update | Service persistence | R3 |
| `bucket_cors_r4_empty_vec_sends_empty_array` | Explicit clear | Service persistence | R4 |
| `bucket_cors_r5_invalid_rules_rejected_no_calls` | Missing required fields and duplicate names before create/list/update | Server-only limits | R5 and B2 CORS docs |
| `bucket_cors_r6_unknown_operation_maps_other` | Unknown operation parses and reserializes identically | Service accepts the unknown operation | R6 fixture |
| `bucket_cors_r7_max_age_option_u32` | Zero is sent, absent rejected on write, negative unrepresentable | Server maximum | R7 and B2 CORS docs |
| `bucket_cors_r8_service_error_unchanged` | Code and message survive | Other response codes | R8 fixture |

The named fixtures above are planned files to be created during implementation, not existing sources.
