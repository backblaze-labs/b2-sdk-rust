---
type: reference
title: "Testing the B2 Rust SDK"
description: "A green test run is only evidence for what it exercised."
status: active
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---
# Testing the B2 Rust SDK

A green test run is only evidence for what it exercised. This file says what each kind of test proves,
how to run it, and how to show that a test pins the behavior a PR claims.
The rules every PR follows (TDD loop, five kinds, evidence) are in [testing-standard.md](testing-standard.md).

## Test levels

| Level | Where | Run it with | Proves | Does not prove |
| --- | --- | --- | --- | --- |
| Unit, `MockTransport` | `src/**` unit tests and `tests/*.rs`; responses replayed from `tests/fixtures/v4/` | `make test` | Logic above the `HttpTransport` seam: the method, path, headers and body the SDK builds, how it decodes a response, and the retry count | What `reqwest` puts on a socket, and that B2 answers that way |
| Wire | `wiremock` servers driven through the real `reqwest` backend | `make test` | Real HTTP framing: headers, body bytes, redirects, timeouts and the host allowlist | That B2 answers that way |
| Property | `proptest` in unit tests | `make test` | Invariants over many inputs: percent-encoding round trips, and the large-file part planner (parts cover the object exactly, with no gap or overlap, within the size limits) | Behavior for inputs the generator never produces |
| Mutation | `cargo-mutants`, scoped to the diff | `cargo mutants --in-diff <diff-file>` | That the tests fail when auth, retry, checksum or URL logic is broken | Anything outside the mutated modules |
| Live B2 | Ignored tests in `tests/live_b2.rs` using `B2_APPLICATION_KEY_ID` and `B2_APPLICATION_KEY` | Weekly or manual **Live B2 integration tests** workflow on `main` | Real B2 behavior for that account on that day | Other accounts, regions or later B2 releases |
| Standalone simulator | `tests/standalone_simulator.rs` over the SDK's reqwest transport | Set `B2SIM_URL` and run `bash scripts/test-standalone-simulator.sh` | SDK behavior over HTTP against an independent implementation | Live B2 behavior or scenarios outside this suite |

Unit tests on the `MockTransport` seam open no socket. They assert the request the SDK builds and
the number of attempts the retry policy makes. Fixtures under `tests/fixtures/v4/` hold the B2 API v4
response bodies, so the expected value comes from a recorded response and not from the code under test.

## How to run

```sh
make test     # cargo test --all-targets: unit, wire and property tests; live tests skip without credentials
make verify   # the one gate: fmt check, clippy -D warnings, tests, docs, review-tooling tests
```

`make verify` ends with `verify: OK` when it is healthy. It mirrors CI. Run it before you report a task
complete and paste the output. If a test fails, fix the code, not the test.

## The in-crate simulator

The `client-simulator` module in `src/transport/` is an offline B2 simulator that implements the
`HttpTransport` trait. It needs no credentials and no network. It implements a subset of B2
endpoints and returns `501` for the rest. A capability whose endpoint the simulator does not model is
proven by its `MockTransport` unit tests and `make verify` only. State that in the PR. Do not report a
simulator-backed check for it.

The simulator proves that the SDK works against the B2 behavior the simulator models. It does not
prove that B2 behaves the same way. Only a live test proves that.

## The standalone simulator

The `standalone-simulator` CI job and sdkharness use the default `b2` profile from
[backblaze-labs/b2-simulator](https://github.com/backblaze-labs/b2-simulator). The job pins the commit
in sdkharness's `simulator.pin` at the time this suite was added. Update both pins deliberately
when comparing results across the two projects.

From the SDK checkout, start a fresh simulator using its own lifecycle helper (Node 22 in CI),
or reuse a simulator already started by another runner:

```sh
bash scripts/test-standalone-simulator.sh ../b2-simulator
B2SIM_URL=http://127.0.0.1:18080 bash scripts/test-standalone-simulator.sh
```

The suite uses the simulator's fixed test credential. The runner binds a new simulator to
`127.0.0.1`. The test client accepts only HTTP origins on `127.0.0.1` or `localhost` with
an explicit nonzero port. Its transport checks the loopback host and configured port before
every API call, streaming upload, and streaming download, including requests to URLs returned
by the simulator.
The direct Cargo tests are ignored in the default suite and explicitly selected by this runner.
Missing configuration, failed authorization, and unexpected API errors fail the standalone run.

The simulator checkout in GitHub Actions needs a `SIMULATOR_FETCH_TOKEN` secret with
`Contents: read` on the private simulator repository. The checkout uses the token without
persisting it. The job skips fork and Dependabot PRs, where the credential is unavailable.
A missing token on an eligible run fails the setup step as `NOT RUN`.

| Surface | In-crate simulator | Standalone simulator and disposition |
| --- | --- | --- |
| Native API endpoint coverage | Authorization, bucket and key CRUD, upload and download, file listings and metadata, large-file start/parts/finish/cancel, hide/delete/copy, Object Lock updates, and notification rule get/set | The pin models the same Native endpoint families. The HTTP suite exercises bucket/key CRUD, upload and ranged downloads, file versions and copy, multipart completion, and SSE-C and legal hold. Other endpoint scenarios remain in the existing suites. |
| Repeat `b2_hide_file` on an already hidden name | Returns HTTP 400 `already_hidden` | `NOT_SUPPORTED` at the pin. It succeeds and creates a second marker. The suite checks that outcome and reports it explicitly. |
| Implicit bucket encryption | No default SSE-B2 on a newly created bucket | The standalone `b2` profile defaults to SSE-B2. The suite uses explicit SSE-C when it tests customer-key behavior and leaves the simulator's default profile intact. |
| Unmodeled API routes | Returns HTTP 501 for an unknown Native endpoint | The standalone Native dispatcher returns HTTP 400 `bad_request` for unmodeled endpoints. Its S3 surface uses HTTP 501 `NotImplemented` for unsupported operations. Neither status is treated as a general skip by the Rust suite. |
| S3, Partner API, and webhook delivery | `NOT_SUPPORTED` in the in-crate Native transport. It stores notification rules without delivering events. | The standalone server also models S3, Partner API routes, and loopback webhook delivery. Those surfaces are outside this SDK's standalone Native suite. |

## Showing a test pins the fix

For every behavior a PR adds or fixes:

1. Write the test first and watch it fail on the old code.
2. After the fix, undo the one line that makes it work (or remove the guard) and run the test again. It
   must fail. Paste that failure in the PR.
3. If undoing the fix still passes, the test is not pinning it. Common causes: the mock returns the
   expected value no matter what was sent, the assertion accepts any error (assert the specific
   variant), or the scenario never reaches the changed path.

Tests must also fail for the right reason. An unrelated error, such as a timeout or a mock that returns
an empty `200`, must not satisfy an assertion meant for a specific failure.

## Mutation checks

Run `cargo-mutants` on the diff, not on the whole crate. Scope it to the modules where a silent defect
costs most: authorization, retry, checksum (SHA-1 and part hashes) and URL building. Run it offline.

```sh
git diff origin/main...HEAD > "$TMPDIR/pr.diff"
cargo mutants --in-diff "$TMPDIR/pr.diff" --file src/auth --file src/retry
```

Each surviving mutant is a behavior no test pins. Add a test that kills it, or state why the mutant is
equivalent. The score is information; it is not a PR check. Adjust the `--file` paths to the module
layout in [ARCHITECTURE.md](../ARCHITECTURE.md).

## Live B2 tests

The [Live B2 integration tests workflow](../.github/workflows/live.yml) runs weekly and can be
dispatched manually on `main`. Configure `B2_APPLICATION_KEY_ID` and `B2_APPLICATION_KEY` as secrets in
the GitHub Environment `live-tests` and restrict deployments to `main`. Use a dedicated throwaway
account and an account-wide application key with `listBuckets`, `writeBuckets`, `deleteBuckets`,
`listFiles`, `readFiles`, `writeFiles`, and `deleteFiles`. Missing credentials fail the job.

Ordinary tests leave the live functions ignored. The live job explicitly runs the SSE-C re-key
round trip with a private disposable bucket and verifies the copied bytes and SHA-1. The pre-run
and post-run sweeps remove only fixtures matching the reserved `rust-sdk-ci-` naming scheme and
re-list to check that none remain. Reserve this bucket namespace for the Rust test suite. The
post-run sweep runs after a failed test, and the next run's pre-sweep can recover fixtures after a
runner interruption. The workflow summary reports each outcome, and a single workflow issue on
`main` tracks failures until a run passes.

Add or extend a live test when the PR:

- adds a B2 call, or changes the body, headers or query of an existing one;
- depends on B2 behavior: encryption, Object Lock, replication, large files and copies, file info,
  error codes, retries or reauthorization;
- fixes a bug caused by B2 behaving differently from its docs.

Pure client logic (option validation, redaction, concurrency inside the SDK), docs and CI changes need
none. When a live test is needed but cannot be written (the key lacks a capability, or the feature needs
a second account), say so in the PR with what you verified instead. That check is NOT RUN.

## Specs and the `Verify:` method

Each requirement in `docs/product-specs/**/spec.md` ends with `— Verify: <method>`. The method names the
test that pins the requirement, for example `parallel_download_survives_name_change`. When you add a
requirement, name its test in the same change. When you add a test for a requirement, check that the
`Verify:` line names it. A requirement with no named test has no proof.

## Reporting what you ran

In the PR, list each level you ran and its result. A check that did not run is **NOT RUN**, never PASS,
and an optional tool that is missing is not a passing check. Say what you could not verify (for example,
no live B2 access) so a reviewer knows what is still open.
