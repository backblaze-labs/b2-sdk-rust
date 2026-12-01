---
type: Plan
title: "Plan: Bounded concurrent part upload"
description: "Steps, files and green condition for semaphore-bounded parallel part upload with abort, drop-cancel and memory bound."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/large-concurrent-parts/spec.md
---

# Plan: Bounded concurrent part upload (from intent.md and spec.md)
Wave: 2. Depends on: foundation (Wave 0), large-multipart.

## Files that change
- `src/files/upload.rs` (`concurrency` option)
- `src/files/large_upload.rs` (scheduler and task-abort guard for the existing part loop)
- `tests/large_concurrent_parts.rs` (mock transport recording peak in-flight calls, buffer gauge)
- `tests/fixtures/v4/` (reuse the large-file fixtures; add delayed/failing scripted responses)
- `../rust-sdk-demo/src/capabilities/large_concurrent_parts.rs`

## Order of work
1. Add `concurrency` option, default 4, reject 0 and above 32 (R1). The 32 cap is an SDK recommendation to bound in-flight resources, not a B2 service limit; see `docs/product-specs/features/large-concurrent-parts/spec.md` Limits & caveats and R1, which record blazer's lack of an upper cap.
2. Semaphore acquired before the part is read from the source (R2); permit held across per-part retries (R8).
3. Buffer gauge and release on finish/fail; assert `concurrency x part size` bound (R3).
4. Record results by part number so finish gets ordered `partSha1Array` (R5); `concurrency = 1` equals sequential request order (R4).
5. First unrecoverable error aborts siblings, cancels the large file, returns the first error, discards later ones (R6).
6. Drop guard aborts every spawned task and cancels the large file (R7).
7. Distinct upload URL per in-flight part (R8); all futures `Send + 'static` (R10).
8. Compare stored bytes with the original input and compare ordered per-part SHA-1 values against independently calculated slice hashes (R9). Exercise genuinely out-of-order completions and assert peak in-flight work exceeds one; use a fixed fixture for sequential request order. The property test covers bounded random inputs, not live B2 behavior.
9. Fill the demo stub, changie fragment, `make verify`.

## Risks
- Spec area 1: task leaks after error or drop keep uploading and billing; R6, R7.
- Spec area 2: permit released before buffer drop, or mishandled per retry, breaks the memory bound; R3, R8.
- Spec area 3: account-level connection and 429 pressure at high concurrency; absorbed by `errors-retries` `Retry-After`, callers lower the bound.

## Done — green condition (ALL hold before the next feature)

- `make verify` green; paste output.
- Independently pinned expected SHA-1s and original stored bytes cover shared scheduler bugs; a delayed mock proves overlapping, out-of-order parts and the fixed sequence fixture covers concurrency=1. These do not establish live B2 compatibility. Tests that characterize sequential behavior need not fail a concurrency-only revert; the peak-in-flight and out-of-order tests must fail it. These tests pass and each FAILS when its covered behavior is reverted: `concurrency_default_is_4`, `concurrency_rejects_0_and_33_accepts_1_and_32`, `concurrency_never_exceeds_bound`, `concurrency_peak_buffered_bytes_bounded`, `concurrency_1_matches_sequential_request_order`, `concurrent_out_of_order_completion_orders_finish`, `concurrent_part_failure_aborts_siblings_and_cancels`, `concurrent_drop_aborts_all_tasks`, `concurrent_retry_keeps_permit_and_bound`, `concurrent_equals_sequential_result` (property), and the compile-time `assert_send` test.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/large_concurrent_parts.rs` filled; `cargo run` (simulator) reports `large-concurrent-parts` PASS (not PENDING).

If not green after 3 attempts: file issue "large-concurrent-parts: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/large_concurrent_parts.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("large-concurrent-parts")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `large-concurrent-parts` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
