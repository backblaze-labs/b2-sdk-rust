---
type: Plan
title: "Transport and authorization (foundation)"
description: "Build steps and green condition for transport-auth."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/foundation/transport-auth/spec.md
---
# Plan: Transport and authorization (foundation) (from intent.md and spec.md)

Wave: 0. Depends on: core-types.

## Files that change
- `src/client.rs` (new) — `Client` (`Arc<ClientInner>`), `ClientOptions`/builder, construction and authorize, sub-client accessors stubbed.
- `src/auth/mod.rs`, `src/auth/session.rs`, `src/auth/store.rs` (new) — `AuthSession`, the refresh gate (mutex + generation counter), `SessionStore` trait with in-memory and file-backed implementations.
- `src/transport/mod.rs`, `src/transport/reqwest.rs` (new) — `HttpTransport` trait, reqwest backend (User-Agent, timeouts, no redirects, host allowlist); `src/transport/mock.rs` (new) — `MockTransport` replaying `tests/fixtures/v4/`; a shared host-validation helper.
- `src/secret.rs` (new) — redacting secret wrapper type.
- `src/lib.rs`, `Cargo.toml` — `tokio`, `reqwest` (rustls), `base64`, `tempfile` (dev).
- `tests/auth.rs`, `tests/transport_security.rs`, `tests/send_assertions.rs` (new); `.changes/unreleased/<fragment>.yaml` (new).

## Order of work
1. `HttpTransport` trait and `MockTransport` that counts calls by endpoint and replays core-types fixtures (test seam for every later step) (R1, R3).
2. Redacting secret wrapper; mark `Authorization` sensitive (R5).
3. Host-validation helper: https, port 443, `*.backblazeb2.com` or `api.backblazeb2.com`, no userinfo; reqwest backend with redirects disabled (R6).
4. `Client::new(key_id, key, options)`: Basic-auth `GET /b2api/v4/b2_authorize_account`, parse the v4 nesting into `AuthSession`; unknown blocks ignored (R1).
5. Make `Client` concrete, `Clone + Send + Sync + Debug + 'static` over `Arc<ClientInner>`; shared session across clones (R2, R3).
6. 401 handling: single coalesced re-authorize via generation counter; none for `unauthorized`/`access_denied`; no re-login if authorize itself 401s; second consecutive 401 is `Err` (R4).
7. User-Agent `b2-sdk/<version> (rust/<rustc>; <os>/<arch>)` with validated caller suffix (`InvalidConfig` on CR/LF) (R7).
8. Options: custom transport, API base override, session store; the `danger_` allowlist override (also permits http and non-443); in-memory and file store (JSON, never the key, atomic replace, 0700 parent on Unix, >1 MiB or corrupt is a cache miss, reuse only for same `ApplicationKeyId`, discard sessions failing URL validation) (R6, R8).
9. Timeouts: no whole-call timeout; connect 10s, pool-idle 60s; caller deadline cancels (R9).
10. Run `cargo-mutants` on the refresh gate; `make verify`; changie fragment (R4).

## Risks
- Area 1 (coalesced-refresh gate): barrier test (16 in-flight 401s, exactly 1 refresh) plus a surviving-mutant check on the generation logic (R4).
- Area 2 (host validation is a token-exfiltration boundary): look-alike host, userinfo, http and 302 cases; request a security-reviewer pass (R6).

## Done — green condition (ALL must hold before the next feature)
- `make verify` is green (fmt, clippy -D warnings, tests, docs, review-tooling tests); paste the output.
- These tests pass and each FAILS when its requirement's code is reverted:
  - R1: the authorize unit test over the verbatim fixtures (master, single-bucket, multi-bucket, deleted-bucket `name: null`).
  - R2: the compile-time `assert_send` test calling each public method inside `tokio::spawn`.
  - R3: clone-client test asserting no second authorize call (mock counts authorizes).
  - R4: barrier test (16 simultaneous 401s: exactly 1 refresh, 16 retried successes), second-consecutive-401 `Err` test, 401 `access_denied` no-re-authorize test.
  - R5: the secret-canary test (marker substring count 0 across every error variant and `{:?}`/`{}`).
  - R6: the injection test (`http://…`, userinfo URL, `https://backblazeb2.com.attacker.tld`, 302 redirect) asserting non-followed `InvalidUrlHost` and zero token leak.
  - R7: User-Agent format test and the `"app/1.0\r\nX-Evil: 1"` `InvalidConfig` test.
  - R8: file-store round-trip (no authorize call on reconstruct) and corrupt-file clean-reauthorize test.
  - R9: long-transfer-not-aborted test and caller-deadline-cancels test.
- A `.changes/unreleased` changie fragment is added.
- Foundation has NO demo stub — it is proven by the tests above + make verify.
If not green after 3 focused attempts: file an issue "transport-auth: <blocker>" with the failing output and continue (foundation blocks the run, so flag it prominently).
