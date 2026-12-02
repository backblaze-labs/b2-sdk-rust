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
2. Implement `UploadBody` (`len`, `replayable`, `open`) for `Bytes` and `File` with one-pass SHA-1 (R2, R3, R7). `open` returns a fallible future producing a `Send` stream of `Result<Bytes, std::io::Error>`; preserve open/read failures as matchable `StreamIo` errors with their cause and do not retry a non-replayable body.
3. Send exact `Content-Length`, no chunked encoding; add the `hex_digits_at_end` path for known-length files (R2).
4. Map a 400 SHA-1 mismatch to `ChecksumMismatch` with no retry; keep the "more than one upload using auth token" 400 as a new-URL case (R3).
5. Validate and percent-encode name and `X-Bz-Info-*` (`%20`, `/` literal); add the codec property test (R4).
6. Pre-network limit checks: 7,000 / 2,048 bytes, 10 entries, `InvalidConfig` with zero requests (R5).
7. Retry via the shared executor: discard URL, new URL (max 5), up to 20 tries, 429 waits `Retry-After` and reuses the URL; never reauthorize in response to an upload-token failure; replayable-only retry (R6, R7). A fresh `b2_get_upload_url` still uses the shared API auth gate for an expired account token. Treat outcome-unknown transport errors as renewal-eligible for replayable bodies and test them.
8. Threshold dispatch: at or below threshold single request, above delegate to `large.multipart`, unknown length to `large.unbound_incremental` (R8). Implement the minimum sequential delegate here: the former Wave 2 stub conflicted with this feature's required threshold and unknown-length green tests. Wave 2 still owns the full multipart, concurrency, resume, and incremental feature gates.
9. Host allowlist check before the token is sent; wrap upload authorization tokens in a redacting `Secret<String>`, document the public type change, and assert canary absence from the response, pooled URL and errors (R9).
10. URL pool returns a URL only after success; assert `Send` and drop-cancellation (R10).
11. Fill the demo stub, add the changie fragment, run `make verify`.

## Risks
- Spec area 1: wrong percent-encoding corrupts names silently; R4 example and property tests are the guard.
- Spec area 2: reusing a URL after failure leaks a token to a poisoned pod; R6 and R10 tests are the guard.
- Spec area 3: threshold drift with `large-multipart` part sizing; both must read the same session part-size value (R8).

## Done — green condition (ALL hold before the next feature)

- `make verify` green; paste output.
- These existing tests pass and each FAILS when its covered behavior is reverted: `upload_small_file_returns_version` (including exact content length and SHA-1), `upload_hex_digits_at_end_appends_sha1`, `upload_token_conflict_renews_and_checksum_error_does_not`, `upload_percent_encodes_metadata_values`, `upload_percent_encodes_metadata_names`, `upload_name_codec_round_trips_utf8`, `upload_validates_encoded_info_limits_before_network`, `upload_503_fetches_new_url_without_reauthorize`, `upload_401_renews_upload_token_without_reauthorizing`, `upload_non_replayable_fails_once_even_on_retryable_status`, `upload_known_length_threshold_boundary`, `upload_rejects_lookalike_host_before_sending_token`, `upload_redacts_secrets_echoed_in_error_code_and_request_id`, and `upload_drop_discards_the_inflight_url_and_future_is_send`.
- Additional boundary tests: `unknown_length_stream_dispatches_single_and_multipart_at_threshold`, `upload_429_waits_and_reuses_the_same_url`, `upload_exhausts_five_urls_without_reauthorize`, `upload_token_conflict_renews_and_checksum_error_does_not`, `upload_outcome_unknown_renews_url`, and `upload_body_read_error_surfaces_cause_without_retry`. The scripted transport checks request contents and control flow; it does not prove live B2 behavior. The SHA-1 of `abc` is a fixed independent expectation.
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
