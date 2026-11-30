---
type: reference
title: "Testing standard"
description: "How a change to the B2 Rust SDK is tested and how its tests are reviewed."
status: active
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---
# Testing standard

How a change to the B2 Rust SDK is tested and how its tests are reviewed. It builds on
[testing.md](testing.md) (what each test level proves and how to run it) and on the rules in
[AGENTS.md](../AGENTS.md) and [REVIEW.md](../REVIEW.md). Where both speak, the stricter rule applies.

Expect five kinds of test: **unit, integration, contract, system, security**. Resilience (fault
injection) and health (golden path) checks are kinds of system test, not a sixth kind.

## The loop (TDD)

1. **RED**: write the test first and run it. It must fail, for the reason in its name. Paste the failing output.
2. **GREEN**: write the smallest change that makes it pass. Never edit the test to make it pass.
3. **REFACTOR**: clean up with the tests green, then run `make verify` again.
4. **PROVE**: revert the production change. The new test must fail again. Paste that output. A test that
   passes with or without the change is a defect, not a result. A test that pins behavior that already
   exists has no production change to revert. Instead, break the production line the test names by hand,
   run the test alone, paste the failure, and do not commit the break (evidence level L3). If no single
   line can be broken, say so and state L1.
5. A bug fix starts with a failing regression test, committed before the fix.
6. A skipped test is NOT RUN, never PASS. Say so in the pull request.
7. Never delete, skip, loosen or retire a test to get green. If a test fails, fix the code, not the test.
   Retiring a test is a human decision.

## The five kinds in the SDK

| Kind | What it is here | Where | How to run | Minimum bar for a PR |
| --- | --- | --- | --- | --- |
| Unit | One function or type, in process, no network, no credentials. Includes `MockTransport` tests, `wiremock` wire tests and `proptest` property tests. | `src/**`, `tests/` | `cargo test`; full gate `make verify` | Every new or changed branch has a test. A request change asserts the method, path, headers and body. |
| Integration | The SDK against real B2, with a throwaway key. Skips when the two key variables are unset. | Live-gated tests | `B2_APPLICATION_KEY_ID=... B2_APPLICATION_KEY=... make test` | Run it when the change touches the request or response path. With no credentials, write NOT RUN and why. |
| Contract | The claims we make about the B2 API and our public surface, one check per claim: the `Verify:` line of each spec requirement. | `docs/product-specs/`, `tests/` | The test the `Verify:` line names | Each added or changed requirement has a named test. |
| System | The built library end to end against the in-crate simulator, none of the SDK mocked. | The sibling demo (`../rust-sdk-demo`), run with `cargo run` | See [testing.md](testing.md) | A user-visible behavior change has one system check where the simulator models it. |
| Security | No secret appears in any log line, error, `Debug` output or serialization. Bad, expired and wrong-scope credentials fail closed. | Redaction and reauthorization tests | `cargo test redact`; `cargo test reauth` | A change that touches auth, logging, errors, signed URLs, credentials or parsing adds or updates a security test. |

`cargo audit` and the CI security scans run as static checks. They complement, and do not replace, the
security tests.

For a kind with nothing to test in a given change, state "not applicable" with a reason in the PR.

## Evidence in every pull request

For each behavior you add or fix, give the test name, the command, the tail of the output, and the
revert proof. Paste the `make verify` output; a healthy run ends with `verify: OK`.
State the evidence level of each new test:

- **L1**: read against its name.
- **L2**: reached by coverage.
- **L3**: one break, caught once.
- **L4**: the break caught three times, with the test run alone.
- **L5**: a real historical bug, caught when its fix is reverted.

Do not write "tests pass" without the output. Do not write "this test catches bugs": name the break and
the level.

## Rules for every test

- The name states the claim. The assertion checks exactly that claim, nothing weaker.
- The expected value comes from the specification, a recorded fixture or a literal, never from the code
  under test.
- No assertion that cannot fail: no loop that may run zero times, no `is_err()` check on a call that can
  fail in other ways (match the specific error variant), no assertion inside a branch the test never
  reaches, no `#[ignore]` body.
- No sleeps for timing, no shared state between tests, no order dependence, no unseeded randomness. In
  async tests, use `tokio::time::pause` for time under test. Use real time only for a bounded wait on a
  deadline or timeout under test, with a ceiling far above the expected time. Keep failing `proptest`
  seeds (the `proptest-regressions` files).
- Never put a real credential in a test, fixture or log.
- Coverage is a floor, not proof. A test added only to raise coverage is not wanted.

## Mutation

Mutation testing with `cargo-mutants` on the diff of auth, retry, checksum and URL modules is optional
and runs offline. Its score is for information; it is not a PR check. See [testing.md](testing.md).

## Who reviews

Approval always comes from a code owner in `.github/CODEOWNERS`, as [REVIEW.md](../REVIEW.md) says. An
agent's approval never counts as a person's, and the person directing an agent counts as one reviewer.
Suggested weight by what the change touches:

- **Documentation, comments, changelog, test-only PRs**: one code-owner approval.
- **Ordinary code**: one code-owner approval, from someone other than the author or the agent.
- **Higher risk** (a second person is suggested): authentication, reauthorization and retry, SSE-C and
  SSE-B2 key handling, large-file upload and resume, key management, wire format, and
  `.github/workflows/`.

## Adding a kind

If none of the five fits (for example browser or performance tests), open a PR that adds a section to
this file with the name, why the five do not cover it, where the tests live, the command, the minimum
bar, and an owner. A code owner approves it as for any change.
