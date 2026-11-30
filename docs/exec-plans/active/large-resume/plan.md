---
type: Plan
title: "Plan: Resume an unfinished large-file upload"
description: "Steps, files and green condition for resuming via b2_list_unfinished_large_files and b2_list_parts with strict part verification."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/large-resume/spec.md
---

# Plan: Resume an unfinished large-file upload (from intent.md and spec.md)
Wave: 2. Depends on: foundation (Wave 0), large-multipart, files-metadata (and large-concurrent-parts for missing-part upload).

## Files that change
- `src/files/upload.rs` (`resume` option, unfinished-file lookup, part reconciliation)
- `src/listing.rs` (consume the `b2_list_parts` and unfinished-large-files paginators; no new paginator if `files-metadata`/`files-list` supplies them)
- `tests/large_resume.rs`
- `tests/fixtures/v4/` (`b2_list_unfinished_large_files`, `b2_list_parts` incl. a >1,000-part paginated page set)
- `../rust-sdk-demo/src/capabilities/large_resume.rs`

## Order of work
1. `resume` option default off; off path identical to `large.multipart`, no `b2_list_parts` call (R1).
2. Find the unfinished file by bucket and exact name; none found starts a new large file (R2).
3. More than one match: `InvalidConfig` naming file IDs, choose none, cancel none (R3).
4. List all parts following `nextPartNumber` until null; reuse a part only when number, `contentLength` and `contentSha1` match the source (R4).
5. Pre-upload verification: mismatched part fails `ChecksumMismatch`, part beyond layout fails `InvalidConfig`, zero `b2_upload_part` calls, nothing cancelled (R5).
6. Upload only missing parts via the concurrent-parts rules; finish with the full ordered `partSha1Array` (R6).
7. Compare explicit retention, legal-hold and encryption with the unfinished file; omitted lock options preserved (R7).
8. SSE-C requires a non-empty caller key ID, never derived from the key; extend the secret canary (R8).
9. Credit reused parts in progress, skipped if the `client-progress` hook is absent (R9).
10. Ignore `resume` for sources at or below the threshold (R10).
11. Fill the demo stub, changie fragment, `make verify`.

## Risks
- Spec area 1: reusing a part whose content differs from the source finishes a corrupt file; R4 SHA-1 comparison and R5. A changed source stays out of scope and is documented.
- Spec area 2: SSE-C parts skipped under a wrong key are undetectable by B2; R8.
- Spec area 3: resuming the wrong upload when names repeat; R3 fails rather than choosing.

## Done — green condition (ALL hold before the next feature)

- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `resume_off_starts_new_large_file`, `resume_without_unfinished_starts_new`, `resume_multiple_unfinished_same_name_fails_cancels_none`, `resume_paginates_list_parts`, `resume_reuses_only_matching_parts`, `resume_mismatched_part_fails_checksum_mismatch`, `resume_extra_part_fails_invalid_config`, `resume_uploads_only_missing_and_finishes_ordered`, `resume_rejects_lock_mismatch`, `resume_rejects_encryption_mode_mismatch`, `resume_omitted_locks_preserved`, `resume_sse_c_requires_key_id` (and its canary test), `resume_progress_credits_reused_parts` (skipped only if `client-progress` is absent), `resume_ignored_for_small_files`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/large_resume.rs` filled; `cargo run` (simulator) reports `large-resume` PASS (not PENDING).

If not green after 3 attempts: file issue "large-resume: <blocker>", mark the stub Skipped with the link, continue.

## Simulator support (overrides the demo clause above)

The B2 endpoint(s) this capability uses return `501 unsupported_operation` in the in-crate simulator
(`client-simulator`), so a simulator-backed demo `PASS` is **not reachable**. The green condition for this
capability is therefore satisfied by the **unit tests above (MockTransport scripts the responses) + `make
verify`**. The demo stub `../rust-sdk-demo/src/capabilities/<mod>.rs` is implemented but returns
`Skipped("simulator does not implement this endpoint — covered by unit tests; run live to exercise end to end")`,
**not** `PASS` and **not** `PENDING`. A live (`B2_DEMO_MODE=live`) run exercises it end to end.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/large_resume.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("large-resume")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `large-resume` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
