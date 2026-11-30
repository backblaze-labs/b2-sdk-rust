---
type: Plan
title: "Client construction and authorization"
description: "Build order and proof for the Client, authorization session, refresh, persistence, transport and host validation."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/client-auth/spec.md
---

# Plan: Client construction and authorization (from intent.md and spec.md)

Depends on: `core-types` (newtypes, wire types, fixtures) and `errors-retries` (the `Error` type). This
is wave 0; no feature module may start before it.

## Files that change

- `Cargo.toml` — add `tokio`, `reqwest` (rustls, no default features + json/stream), `serde`, `serde_json`,
  `url`, `http`, `bytes`, `secrecy`, `zeroize`; set strict clippy lints and MSRV.
- `src/lib.rs` (new re-exports) · `src/client.rs` (new) · `src/auth/mod.rs`, `src/auth/session.rs`,
  `src/auth/refresh.rs` (new) · `src/transport/mod.rs`, `src/transport/reqwest.rs`,
  `src/transport/mock.rs` (new) · `src/auth/store.rs` (session store) (new).
- `tests/fixtures/v4/authorize_account_*.json` (master, single-bucket, multi-bucket, deleted-bucket).
- `tests/client_auth.rs` (new integration test).

## Order of work

1. Define the `HttpTransport` trait and the `MockTransport` that replays fixtures (R1, R8 test seam).
2. Implement `b2_authorize_account` and `AuthSession` parsing against the v4 fixtures (R1).
3. Implement `Client` / `ClientInner`, cheap clone, the `Send` futures, and the sub-client accessors (R2, R3).
4. Implement the coalesced single-refresh 401 gate with the generation counter (R4).
5. Implement the redacting credential wrapper and sensitive-header marking (R5).
6. Implement host validation and wire the reqwest backend with no-redirect + User-Agent + timeouts (R6, R7, R9).
7. Implement the session store trait, in-memory default and file-backed store (R8).

## Risks

- The refresh gate (concern 1): a wrong generation check causes a refresh storm or a missed refresh.
  Mitigation: the R4 barrier test plus a `cargo-mutants` gate on `src/auth/refresh.rs`.
- Host validation (concern 2): look-alike hosts. Mitigation: the R6 adversarial-URL test; fuzz the
  validator later (`core-types` owns the fuzz target).
- reqwest 0.13 requires opting into `json`/`stream`; forgetting them breaks the build. Mitigation: the
  exact feature list is pinned in step 0's `Cargo.toml` change.

## Proof

- R1: `tests/client_auth.rs::authorize_parses_v4_fixtures` — fails if the parser reads a v2/v3 shape.
- R2: `tests/send_bounds.rs::client_methods_are_send` — compile-time, fails if any future is `!Send`.
- R3: `clone_shares_session` — asserts one authorize across two clones.
- R4: `concurrent_401_coalesces_one_refresh` — 16 barrier-synced 401s → 1 refresh; second 401 → `Err`.
- R5: `secrets_never_formatted` — canary substring count 0 across errors and `{:?}`/`{}`.
- R6: `rejects_non_allowlisted_hosts` — `http`, userinfo, look-alike, 302 → `InvalidUrlHost`, no leak.
- R7: `user_agent_rejects_crlf_suffix`.
- R8: `file_store_round_trips_without_reauth` and `corrupt_file_reauthorizes`.
- R9: `no_client_level_total_timeout` and `caller_deadline_cancels`.

Each proof line names a test that fails when its requirement's code is reverted. `make verify` must end
with `verify: OK` and the output pasted in the PR.
