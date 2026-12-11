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
| Mutation | `cargo-mutants` on the PR diff and the entire crate before release | See [Mutation checks](#mutation-checks) | Which generated changes cause an offline test to fail | Correctness for changes outside the generated set |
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

## Line-coverage gate

The Linux CI coverage job runs the all-feature unit, integration and loopback wire suites.
It requires 94% line coverage and fails if there are no nonempty coverage profiles.
Live B2 tests require credentials and are outside the gate. Keep unit test bodies in files
named `*_tests.rs` or `tests.rs` so the report can exclude them without dropping library lines.
The report also excludes integration test files under `tests/`.

Run the threshold locally with matching LLVM tools installed:

```sh
cargo llvm-cov clean --workspace
cargo llvm-cov --locked --all-features --lib --tests --no-report
find target/llvm-cov-target -type f -name '*.profraw' -exec chmod u+r {} +
cargo llvm-cov report --ignore-filename-regex '(_tests|/tests)\.rs$' --fail-under-lines 94 --show-missing-lines
```

The job log and summary list coverage by source file and identify missing lines. When profile
data is available, the `coverage-report` artifact contains the text summary and annotated HTML,
including for runs below the threshold.

Cover reachable code with tests that assert meaningful behavior. A line may be excluded only
when it cannot execute on the coverage target or is unreachable by construction. Use the
narrowest applicable in-source `#[cfg(...)]` or coverage annotation, add a one-line reason
beside it, and list each coverage-specific exclusion here. Existing target and feature gates
still determine which code is compiled.

| Excluded path | Reason |
| --- | --- |
| Unsupported-target sync entry point in `src/sync/mod.rs` | A target-specific `cfg` keeps this entry point out of the Linux build. The portable `unsupported_platform_sync` test still exercises the diagnostic. |

Line coverage shows which library lines ran. Mutation testing checks whether the
assertions detect changes to those lines. The [mutation gate](#mutation-checks) from
[#168](https://github.com/backblaze-labs/b2-sdk-rust/issues/168) checks PR diffs and
requires a crate-wide run before release.

## The in-crate simulator

The `client-simulator` module in `src/transport/` is an offline B2 simulator that implements the
`HttpTransport` trait. It needs no credentials and no network. It implements a subset of B2
endpoints and returns `501` for the rest. A capability whose endpoint the simulator does not model is
proven by its `MockTransport` unit tests and `make verify` only. State that in the PR. Do not report a
simulator-backed check for it.

The simulator proves that the SDK works against the B2 behavior the simulator models. It does not
prove that B2 behaves the same way. Only a live test proves that.

## The standalone simulator

Point `B2SIM_URL` at a running B2 simulator and run the suite:

```sh
B2SIM_URL=http://127.0.0.1:18080 bash scripts/test-standalone-simulator.sh
```

The test client accepts HTTP origins on `127.0.0.1` or `localhost` with an explicit
nonzero port. Its transport checks the host and port before each API request, streaming
upload, and streaming download. The direct Cargo tests are ignored in the default suite
and selected by the runner. Configuration and API failures fail the standalone run.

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

The release gate is zero unjustified survivors. The **Mutations** workflow checks each PR and
merge group with `--in-diff`. Nightly runs, manual runs, and pushes of batched release notes to main run the
crate-wide gate. The workflow result for the exact release commit is the authoritative
zero-survivor check. Its OS matrix matches the Go SDK:

| Runner | Coverage |
| --- | --- |
| `ubuntu-latest` | Shards the full all-features inventory across the offline unit, integration and wire suites, including the Linux permission-restoration path. |
| `macos-latest` | Exercises directory permissions, the device and inode of the opened directory, and the native macOS permission-restoration path. |
| `windows-latest` | Exercises native session file replacement and sharing-violation retry behavior. |

**Justified platform skip.** The production call to the unsupported-platform sync fallback
compiles only outside Linux, macOS and Windows, so no matrix runner can execute that branch.
The portable unit test still checks the error returned by `unsupported_platform_sync`.

CI fails on a missed mutant, a build timeout, or a failed unmutated baseline.
Test-phase timeouts of individual mutants count as caught only when the
unmutated baseline passed and the mutation report contains no missed mutants.
Cargo reports mutants that fail to compile as **unviable**. Report them separately from kills.

To reproduce the CI run locally, start in a clean checkout without live B2 credentials:

```sh
cargo install cargo-mutants --locked --version 27.1.0
cargo install cargo-nextest --locked --version 0.9.152
cargo fetch --locked
export NEXTEST_PROFILE=mutations
export CARGO_NET_OFFLINE=true PROPTEST_RNG_SEED=168 CARGO_PROFILE_TEST_DEBUG=0
git diff origin/main...HEAD -- '*.rs' > "${TMPDIR:-/tmp}/sdk-mutations.diff"
cargo mutants --test-tool nextest --all-features --jobs 2 --timeout 600 --in-diff "${TMPDIR:-/tmp}/sdk-mutations.diff" -C=--locked -C=--all-targets
cargo mutants --test-tool nextest --all-features --jobs 2 --timeout 600 -C=--locked -C=--all-targets
```

The mutation profile stops other tests at the first failure. Its decoder progress test has a
five-second deadline to consume one-byte inputs. This catches a cursor stuck at offset zero.
A timeout of the overall mutation run remains a gate failure.

Start triage with auth, retry, URL construction and checksums (including multipart hashes).
Use `mutants.out/missed.txt` and the generated diffs to write a behavioral test. Run it on the
mutated line, record the failing assertion, then run it on clean source. A timeout, a
platform-specific path that the runner did not compile, or a test that failed for an unrelated
reason needs investigation. Before tagging, the release manager and tag workflow both check for
a successful full run on the release commit. See [RELEASE.md](../RELEASE.md#steps).

### Justified equivalents

The reviewed skip annotations in [the mutation configuration](../.cargo/mutants.toml) match the
individual operator substitution. A function-wide skip would also remove other mutations in its
parser. A moved expression will be examined again until its exclusion is reviewed.
Use `cargo mutants --no-config --list` to inspect the original inventory.

| Function | Skipped substitution | Why the result is identical |
| --- | --- | --- |
| `Sha1Digest::from_hex` | `(high << 4) \| low` uses XOR instead of OR | Both nibbles are in 0–15, so the high and low operands have no set bit in common. |
| URL percent-decoder `decode` | Join the high and low nibbles with XOR instead of OR | Each valid hex digit contributes four disjoint bits, as in the SHA-1 parser. |
| Basic-auth `base64_encode`, first join | OR to XOR when joining the first two octets | Shifts place the bytes in bits 16–23 and 8–15. |
| Basic-auth `base64_encode`, second join | OR to XOR when adding the last octet | Bits 0–7 of the combined high bytes are zero. |
| Sync checksum comparison | Remove the explicit unverified-digest arm | The wildcard also returns `Ok(false)` for this variant. |
| Session file open | OR to XOR when combining no-follow and nonblocking | The two flags have disjoint bits. |
| Session directory open | OR to XOR when combining no-follow and directory-only | The two flags have disjoint bits. |
| Linux session directory handle, first join | OR to XOR when adding directory-only to path-only | The flags have disjoint bits. |
| Linux session directory handle, second join | OR to XOR when adding no-follow | Neither preceding flag sets the no-follow bit. |
| Linux session directory handle, third join | OR to XOR when adding close-on-exec | None of the preceding flags sets the close-on-exec bit. |

## Live B2 tests

The [Live B2 integration tests workflow](../.github/workflows/live.yml) runs weekly and can be
dispatched manually on `main`. Configure `B2_TEST_APPLICATION_KEY_ID` and `B2_TEST_APPLICATION_KEY`
as secrets in the GitHub Environment `live-tests` and restrict deployments to `main`. Use a
dedicated throwaway account and an account-wide application key — the account's isolation from
production is the actual security boundary here, not a bucket-scoped key, so
don't re-scope this key down per test group. Missing credentials fail the job.

Ordinary tests leave the live functions ignored. The live job explicitly runs SSE-C re-key,
two-part large-file upload and mixed upload/copy/finish, bucket-scoped key lifecycle,
governance retention and legal hold, and notification-rule round trips in private disposable
buckets. It verifies
downloaded bytes and available whole-file SHA-1 checksums. In addition to the fixture's bucket
and file permissions, the key test needs `writeKeys`, `listKeys` and `deleteKeys`; the retention
and hold test needs `writeFileRetentions`, `writeFileLegalHolds` and `bypassGovernance`; and the
notification test needs `writeBucketNotifications` and `readBucketNotifications`. The live key
remains account-wide with all capabilities; each created key is scoped to its disposable bucket.
The pre-run and post-run sweeps remove only fixtures matching the reserved `rust-sdk-ci-`
naming scheme and re-list to check that none remain. Reserve this bucket namespace for the Rust
test suite. The post-run sweep runs after a failed test, and the next run's pre-sweep can recover fixtures after a
runner interruption. The workflow summary reports each outcome, and a single workflow issue on
`main` tracks failures until a run passes.

#235 Round B defers application-key, object-lock/retention (including legal hold), and
notification-rule live groups to [PR #267](https://github.com/backblaze-labs/b2-sdk-rust/pull/267).
They are **NOT RUN** in the current workflow. The live-tests key has all capabilities, confirmed in
CI, including `writeKeys`, `listKeys`, `deleteKeys`, `writeFileRetentions`, `writeFileLegalHolds`,
`writeBucketNotifications`, and `bypassGovernance`. PR #267 exercises these capabilities.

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
