---
type: Plan
title: "Plan: Single-request file upload"
description: "Steps, files and green condition for b2_get_upload_url and b2_upload_file with SHA-1, exact length and upload-URL renewal."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-upload/spec.md
---

# Plan: Single-request file upload (from intent.md and spec.md)
Wave: 1. Depends on: foundation (Wave 0).

## Files that change
- `src/files/upload.rs` (`UploadRequest`, `UploadBody` trait, `Bytes`/`File` bodies, upload-URL pool, threshold dispatch)
- `src/files/mod.rs` (`files().upload` accessor), `src/lib.rs` (re-exports)
- `src/types/` (upload URL and file-version wire types; reuse the core-types percent-encoding codec)
- `tests/files_upload.rs` (unit tests on `MockTransport`, plus the codec property test)
- `tests/fixtures/v4/` (verbatim `b2_get_upload_url` and `b2_upload_file` responses)
- `../rust-sdk-demo/src/capabilities/files_upload.rs`

## Order of work
1. Add v4 fixtures and wire types for `b2_get_upload_url` and the created file version; write `upload_small_file_returns_version` first (R1).
2. Implement `UploadBody` (`len`, `replayable`, `open`) for `Bytes` and `File` with one-pass SHA-1 (R2, R3, R7).
3. Send exact `Content-Length`, no chunked encoding; add the `hex_digits_at_end` path for known-length files (R2).
4. Map a 400 SHA-1 mismatch to `ChecksumMismatch` with no retry; keep the "more than one upload using auth token" 400 as a new-URL case (R3).
5. Validate and percent-encode name and `X-Bz-Info-*` (`%20`, `/` literal); add the codec property test (R4).
6. Pre-network limit checks: 7,000 / 2,048 bytes, 10 entries, `InvalidConfig` with zero requests (R5).
7. Retry via the shared executor: discard URL, new URL (max 5), up to 20 tries, 429 waits `Retry-After`, never `b2_authorize_account`; replayable-only retry (R6, R7).
8. Threshold dispatch: at or below threshold single request, above delegate to `large.multipart`, unknown length to `large.unbound_incremental` (R8). Stub the delegates until Wave 2 lands.
9. Host allowlist check before the token is sent; extend the secret-canary test to upload errors (R9).
10. URL pool returns a URL only after success; assert `Send` and drop-cancellation (R10).
11. Fill the demo stub, add the changie fragment, run `make verify`.

## Risks
- Spec area 1: wrong percent-encoding corrupts names silently; R4 example and property tests are the guard.
- Spec area 2: reusing a URL after failure leaks a token to a poisoned pod; R6 and R10 tests are the guard.
- Spec area 3: threshold drift with `large-multipart` part sizing; both must read the same session part-size value (R8).

## Done — green condition (ALL hold before the next feature)

- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `upload_small_file_returns_version`, `upload_sends_exact_content_length`, `upload_hex_digits_at_end_appends_sha1`, `upload_sha1_header_matches_body`, `upload_sha1_mismatch_is_not_retried`, `upload_percent_encodes_name_with_space_and_unicode` (and the codec round-trip property test), `upload_rejects_oversized_info`, `upload_503_fetches_new_url_without_reauthorize`, `upload_401_on_token_fetches_new_url`, `upload_non_replayable_body_fails_once`, `upload_threshold_boundary`, `upload_rejects_lookalike_upload_host` (and the secret-canary test), `upload_drop_cancels_and_discards_url` (and the compile-time `assert_send` test).
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/files_upload.rs` filled; `cargo run` (simulator) reports `files-upload` PASS (not PENDING).

If not green after 3 attempts: file issue "files-upload: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/files_upload.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("files-upload")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `files-upload` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
