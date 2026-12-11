---
type: Plan
title: "Offline simulator transport for tests"
description: "Build steps and green condition for client-simulator."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/client-simulator/spec.md
---
# Plan: Offline simulator transport for tests (from intent.md and spec.md)

Wave: 0. Depends on: core-types + transport-auth.

## Files that change
- `src/transport/simulator.rs` (new) — `Simulator` over `Arc<Mutex<State>>`, handler table, failure script, `seed`/`buckets`/`calls`; gated by `cfg(any(test, feature = "simulator"))`.
- `src/transport/mod.rs` — re-export `Simulator` behind the feature.
- `Cargo.toml` — `simulator` feature; tests declare `required-features = ["simulator"]`; `--all-features` stays in CI.
- `tests/fixtures/v4/` — reuse core-types fixtures (`include_str!`); add only templates the simulator needs.
- `tests/simulator.rs` (new); `.changes/unreleased/<fragment>.yaml` (new).
- Demo (sibling `../rust-sdk-demo`): after Wave 0, uncomment the `b2-sdk` path dependency in `Cargo.toml` and make `DemoCtx` build a simulator-backed `Client` (via the `danger_` allowlist builder), so the demo compiles.

## Order of work
1. `Simulator` state, `HttpTransport` impl: read body first, then lock, count the call, map path to operation name, check the failure script, dispatch; no lock held across an await (R10, R7).
2. Authorize handler returning the nested fixture-shaped session (5,000,000 / 100,000,000 part sizes, fixed token, null `allowed.buckets`/`namePrefix`); issue URLs on `http://b2sim.invalid` (R1).
3. Token enforcement after authorize (401 `bad_auth_token`; authorize without Basic is 401 `unauthorized`); no key or capability enforcement; document it (R6).
4. Bucket handlers: create, list, update, delete, with 409 `duplicate_bucket_name`, 400 `bad_bucket_id`, stale `revision`, refuse delete with files or unfinished large file (R11).
5. Simple upload and by-name/by-ID download (GET, HEAD) with SHA-1 and `hex_digits_at_end` checks, header round-trip, historical versions (R2).
6. Multipart: start, part URL, upload part, finish, cancel; limits (1 to 10,000, >=2 parts, 5,000,000-byte non-final, hash match); ranged download with 206/416 (R3).
7. Listing: lexicographic names, versions newest first, `maxFileCount`/`prefix`/`delimiter`/cursors, null `nextFileName` on last page; `b2_get_file_info`, `b2_delete_file_version` (R4).
8. Fallback: 501 `unsupported_operation` naming an endpoint the simulator does not implement, recorded in `calls()`; non-v4 paths 404 `not_found` (R5). As each newly required endpoint is implemented, update the simulator spec and the named unsupported-endpoint cases to reflect that endpoint while preserving the unknown-operation fallback test.
9. `seed`, `buckets`, `calls` inspection API (R7).
10. `with_failures` scripted failures (endpoint, status, body, Nth call), counted in `calls()` (R8).
11. Fixture-parse test with the SDK's own wire types (R9); 16-task concurrency test (R10).
12. Add explicit simulator demo subchecks for authorization, upload/download, range, version listing, errors, failure scripts and shared state; assert observable results and report PASS only if every subcheck succeeds. Run `make verify` (also with `--all-features`); add the changie fragment.

## Risks
- Area 1 (lenient simulator hides bugs): R5, R6, R9; keep live verification in CI.
- Area 2 (scope creep toward a full B2 clone): subset fixed to the blazer list; growth needs a spec change (R5).
- Area 3 (`with_failures` unchecked against a reference): R8 tests assert SDK behavior only, not B2 behavior.

## Done — green condition (ALL must hold before the next feature)
- `make verify` is green (fmt, clippy -D warnings, tests, docs, review-tooling tests), including `--all-features`; paste the output.
- These tests pass and each FAILS when its requirement's code is reverted:
  - R1: `configured_simulator_authorization_wire_response`, `simulator_rejects_swapped_basic_credentials`, `configured_simulator_client_checks_credential_order`.
  - R2: `upload_then_download_round_trips_bytes`, `sha1_mismatch_is_rejected`, `download_by_id_keeps_historical_version`.
  - R3: `multipart_and_range_download`, `multipart_limits_are_enforced`.
  - R4: `list_paginates_and_delete_removes`.
  - R5: `unsupported_endpoint_returns_501_and_is_recorded`, `non_v4_path_returns_404`.
  - R6: `wrong_key_still_authorizes_documented_non_enforcement`, `missing_token_is_rejected_with_401`.
  - R7: `seed_buckets_and_calls_inspection`.
  - R8: `scripted_503_then_success_exercises_retry`, `scripted_401_expired_token_exercises_refresh`.
  - R9: `every_fixture_response_parses_with_core_types`.
  - R10: `concurrent_uploads_to_simulator` (tokio multi-thread, 16 tasks).
  - R11: `bucket_error_responses_match_b2_shape`.
- A `.changes/unreleased` changie fragment is added.
- After Wave 0, the demo's `Cargo.toml` `b2-sdk` dependency is enabled and `DemoCtx` builds a simulator-backed `Client`; the demo compiles.
- The demo capability `../rust-sdk-demo/src/capabilities/client_simulator.rs` exercises independently named simulator conformance cases and reports `client-simulator` PASS in simulator mode.

## If the green condition fails

If not green after 3 focused attempts: file an issue "client-simulator: <blocker>" with the failing output and continue (Wave 0 blocks the demo and every later wave, so flag it prominently).
