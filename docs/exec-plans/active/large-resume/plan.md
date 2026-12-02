---
type: Plan
title: "Plan: Resume an unfinished large-file upload"
description: "Steps, files and green condition for resuming via b2_list_unfinished_large_files and b2_list_parts with strict part verification."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/large-resume/spec.md
---

# Plan: Resume an unfinished large-file upload

The intent and R1–R10 are in `docs/product-specs/features/large-resume/intent.md` and `docs/product-specs/features/large-resume/spec.md`.
Wave: 2. Depends on: foundation (Wave 0), large-multipart, files-metadata (and large-concurrent-parts for missing-part upload).

## Files that change
- `src/files/upload.rs` (public `resume(bool)`), `src/encryption.rs` (caller-assigned SSE-C key ID), `src/files/copy.rs` (consistent key ID handling), `src/files/large_upload.rs` (unfinished-file lookup, part reconciliation and scheduling)
- `src/listing.rs` (consume the `b2_list_parts` and unfinished-large-files paginators; no new paginator if `files-metadata`/`files-list` supplies them)
- `tests/large_resume.rs`
- `tests/fixtures/v4/` (`b2_list_unfinished_large_files`, `b2_list_parts` incl. a >1,000-part paginated page set)
- `../rust-sdk-demo/src/capabilities/large_resume.rs`

## Order of work
1. `resume` option default off; off path identical to `large.multipart`, no `b2_list_parts` call (R1).
2. Find the unfinished file by bucket and exact name with pages of 100; none found starts a new large file (R2).
3. More than one match: `InvalidConfig` naming file IDs, choose none, cancel none (R3).
4. List all parts following `nextPartNumber` until null; reuse a part only when number, `contentLength` and `contentSha1` match the source (R4).
5. Pre-upload verification: mismatched part fails `ChecksumMismatch`, part beyond layout fails `InvalidConfig`, zero `b2_upload_part` calls, nothing cancelled (R5). When a matching unfinished upload exists, require a known-length replayable body and perform a bounded-memory verification pass followed by a reopened upload pass; document the extra read. If the body cannot be reopened or its length is unknown, fail with `InvalidConfig` without uploading or cancelling the unfinished file. When no unfinished file exists, retain normal multipart behavior, including D7 single-pass uploads. For unknown length, buffer the existing bounded threshold lookahead first: a single-request-sized input ignores `resume`; a larger input performs lookup before applying this rule.
6. Upload only missing parts via the concurrent-parts rules; finish with the full ordered `partSha1Array` (R6). Never cancel an adopted unfinished file after error or drop; test both. A fresh known-length replayable upload with `resume(true)` keeps its unfinished parts on error or drop so it can be resumed. With resume enabled, fresh non-replayable or unknown-length uploads are cancelled on failure because they cannot be resumed; if cancellation fails or times out, report the unfinished file ID. Drop cleanup is best effort and depends on the runtime. With resume off retain the normal cancellation behavior.
7. Compare explicit retention and legal hold; preserve omitted lock options. When no customer key is supplied, accept verified unencrypted or SSE-B2/AES256 unfinished files and reject SSE-C; when a key is supplied, verify mode, algorithm and any reported key MD5 before reusing parts (R7). Compare custom file info and an explicitly selected content type; do not compare `b2/x-auto` because the service may resolve it. Cover inherited SSE-B2 and resolved content type in `resume_inherits_bucket_sse_b2` and `resume_accepts_resolved_content_type`. Treat SDK-managed `sse_c_key_id` using step 8, and compare `large_file_sha1` only if both sides have one; when the unfinished file lacks that metadata, report whole-file verification unavailable. Cover matching SDK-managed metadata with `resume_same_options_with_sdk_info_keys_succeeds`.
8. SSE-C resume requires a non-empty caller key ID, never derived from the key. Use `SseCustomerKey::with_key_id(KeyId) -> Result<Self, Error>` to carry a validated ID; copy uses the same ID, accepts a legacy separate ID only if it agrees, and rejects invalid or conflicting IDs before any request. Validate: reject empty IDs, control characters, and values containing the raw key or its base64 or hex representation, or its MD5 in base64 or hex (including common unpadded and URL-safe encodings), because embedding those secrets in an otherwise non-secret label still exposes them; verify the MD5/base64 rejection in `key_id_validation_rejects_controls_and_key_material`. On every SSE-C upload with a key ID write the reserved `sse_c_key_id` file-info entry (percent-encoded `X-Bz-Info-sse_c_key_id` on a single upload, JSON file info on a large-file start) and reject conflicting caller metadata case-insensitively. Account for that entry in the 10-entry and 2,048-byte secure-header limits and document the resulting available slots. For resume, compare the stored ID with the requested ID and fail closed when either is missing or differs. Extend the secret canary and add tests for matching, absent and mismatched IDs, reserved-name collisions and both limits (R8). This matches blazer [`b2/writer.go`](https://github.com/backblaze/blazer/blob/master/b2/writer.go), which follows the b2-sdk-python caller-assigned ID convention and requires the ID on resume; it is a protective SDK rule, not a claimed B2 service requirement.
9. Credit reused parts in progress, skipped if the `client-progress` hook is absent (R9).
10. Ignore `resume` for sources at or below the threshold (R10).
11. Fill the demo stub, changie fragment, `make verify`.

- **Simulator endpoint work:** Implement `b2_list_unfinished_large_files` from existing unfinished-upload state in start order with bucket/name filtering and `nextFileId` pagination; implement `b2_list_parts` in part-number order with `nextPartNumber`, actual stored part lengths and SHA-1 values. Finishing or cancelling removes the unfinished upload; invalid IDs and malformed cursors return appropriate service errors without changing state.
- Add failing tests for both pagination boundaries, mismatched/duplicate uploads and parts, finish/cancel removal and no mutation on errors. Replace the unconditional demo skip with independent simulator subchecks for no candidate, verified part reuse, mismatch rejection, pagination, lock/encryption checks and progress credit. Sources: [unfinished uploads](https://www.backblaze.com/apidocs/b2-list-unfinished-large-files), [list parts](https://www.backblaze.com/apidocs/b2-list-parts), and R1–R10.

## Risks
- Spec area 1: reusing a part whose content differs from the source finishes a corrupt file; R4 SHA-1 comparison and R5. A changed source stays out of scope and is documented.
- Spec area 2: SSE-C parts skipped under a wrong key are undetectable by B2; R8.
- Spec area 3: resuming the wrong upload when names repeat; R3 fails rather than choosing.

## Done — green condition (ALL hold before the next feature)

- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `resume_off_starts_new_large_file`, `resume_without_unfinished_starts_new`, `resume_multiple_unfinished_same_name_fails_cancels_none`, `resume_paginates_list_parts`, `resume_mismatched_part_fails_checksum_mismatch`, `resume_extra_part_fails_invalid_config`, `resume_uploads_only_missing_and_finishes_ordered`, `resume_rejects_legal_hold_mismatch`, `resume_rejects_retention_mismatch`, `resume_rejects_encryption_mode_mismatch`, `resume_rejects_same_mode_different_retention_timestamp`, `resume_rejects_unreadable_retention`, `resume_omitted_locks_preserved`, `fresh_single_pass_resume_failure_cancels_and_can_be_retried`, `fresh_single_pass_resume_cancel_failure_reports_orphan_id`, `fresh_single_pass_retry_and_cancel_failure_keeps_orphan_id_on_outer_error`, `fresh_single_pass_resume_drop_cancels`, `fresh_unknown_single_pass_resume_failure_cancels`, `fresh_unknown_single_pass_resume_cancel_failure_reports_orphan_id`, `fresh_unknown_single_pass_resume_drop_cancels`, `fresh_known_single_pass_cancel_timeout_reports_orphan_id`, `fresh_unknown_single_pass_cancel_timeout_reports_orphan_id`, `resume_sse_c_requires_key_id` (and its canary test), `resume_progress_credits_reused_parts`, `resume_ignored_for_small_files`.
- `resume_multiple_unfinished_same_name_fails_cancels_none` follows the second unfinished-file page and rejects duplicate exact names; its scripted page cursor is the oracle, not a live service. `resume_paginates_list_parts` follows 1,001 scripted parts and stops at a controlled source error; it does not verify a live 5 GB upload. `resume_rejects_custom_file_info_mismatch` checks that differing metadata fails before any part; `resume_drop_preserves_new_unfinished_upload` checks cancellation on drop against a stalled transport. The expected metadata and cancellation behavior come from this plan and the R3/R5/R7 spec.
- Matching and rejection gates include `resume_inherits_bucket_sse_b2`, `resume_accepts_resolved_content_type`, `resume_same_options_with_sdk_info_keys_succeeds`, `key_id_validation_rejects_controls_and_key_material`, `copy_uses_id_from_customer_key`, and `copy_rejects_conflicting_key_ids_before_request`. These check recorded B2-shaped values and local API behavior, not live encryption.
- Additional focused tests: `resume_nonreplayable_matching_upload_fails_without_effects`, `resume_unknown_short_ignores_resume`, `resume_unknown_large_matching_upload_fails_without_effects`, `sse_c_single_upload_records_key_id`, `resume_sse_c_matching_id`, `resume_sse_c_missing_id_fails`, `resume_sse_c_mismatched_id_fails`, `sse_c_reserved_info_conflict_rejected_before_upload`, `sse_c_key_id_counts_toward_file_info_limit`, and `sse_c_key_id_counts_toward_secure_header_limit`. The rejection tests assert zero part uploads and cancellations. Add `resume_error_preserves_existing_parts`, `resume_drop_preserves_existing_parts`, `resume_new_upload_failure_preserves_parts`, `resume_sse_c_without_key_fails`, and `resume_sse_c_reported_md5_mismatch_fails`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/large_resume.rs` filled; `cargo run` (simulator) reports `large-resume` PASS (not PENDING).


## If the green condition fails

If not green after 3 attempts: file issue "large-resume: <blocker>", mark the stub Skipped with the link, continue.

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
**every** subcheck `PASS` (not a single stub flip). The existing `MockTransport` unit tests remain required alongside this simulator-backed demo.
