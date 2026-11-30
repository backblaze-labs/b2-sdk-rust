---
type: Plan
title: "Download file content by name"
description: "Files, order of work and green condition for streaming download by name with ranges, strict 206 validation and SHA-1 verification."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-download-content/spec.md
---

# Plan: Download file content by name (from intent.md and spec.md)

Wave: 1. Depends on: foundation (Wave 0).

## Files that change

- `src/files/download.rs` (new): `DownloadReader`, `DownloadOptions`/range option, metadata parsing, the shared `validate_range_reply` helper, SHA-1 verification, mid-stream resume.
- `src/files/mod.rs`: declare `download` and expose `files().download_content`.
- `src/types/`: reuse the shared path-segment percent-encoder (`+` to `%2B`); add download metadata/`InvalidRangeResponse` source type only if not already present.
- `src/lib.rs`: re-export the public download types.
- `tests/files_download_content.rs` (new): offline tests against `MockTransport`.
- `tests/fixtures/v4/`: verbatim download response fixtures (200, 206, 404, 401 `expired_auth_token`, gzip body, large file with `contentSha1: none` and `large_file_sha1`).
- `.changes/unreleased/`: changie fragment.
- `../rust-sdk-demo/src/capabilities/files_download_content.rs`: fill the stub for capability `files.download_content`.

## Order of work

1. Add fixtures and failing tests first for the by-name happy path and missing `Content-Length` (R1).
2. Build the by-name request: `GET {downloadUrl}/file/<bucket>/<name>`, raw session token, `Accept-Encoding: identity`; parse metadata headers with percent-decoded `X-Bz-Info-*`; error on missing/invalid `Content-Length` before any byte (R1, R7).
3. Name encoding per segment, `/` preserved, `%20`, `%2B`, UTF-8 escapes (R2).
4. Range option forms with checked arithmetic; length 0 returns an empty stream with zero requests; cap yielded body at positive length (R3).
5. Implement `validate_range_reply` exactly per blazer `validateRangeResponse`, as one shared helper that `files-download-by-id` and `large-parallel-download` reuse; table-test every rejection (R4).
6. Incremental SHA-1 with full-read detection; `large_file_sha1` fallback when `contentSha1` is `none`; report verification unavailable for partial reads (R5, R6).
7. Disable transparent decompression in the transport for this path; assert gzip bytes pass through (R7).
8. Mid-stream resume: re-issue a ranged by-ID request from the next unread byte with the same validation, keeping the hasher consistent with yielded bytes; surface an error when no file ID is known (R8).
9. Error classification: single coalesced 401 refresh; 404 as `ErrorKind::Api` with `status() == 404` (R9).
10. `Send` assertion and drop-cancels-request (R10).
11. Add the changie fragment; fill the demo stub; run the green condition below.

## Risks

- Spec area 1: range validation is an integrity boundary; run the R4 table test plus the surviving-mutant gate.
- Spec area 2: resume plus SHA-1 must keep the hasher consistent with already yielded bytes (R5, R8).
- Spec area 3: resume must address by file ID, never by name, or two versions can be spliced (R8).
- Spec area 4: `InvalidRangeResponse` has no `ErrorKind`; callers match on a source type (R4). Do not add a variant here.

## Done — green condition (ALL hold before the next feature)

- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `download_by_name_returns_stream_and_metadata`, `download_missing_content_length_errors`, `download_name_encoding_roundtrip`, `range_header_forms`, `range_validation_rejects_bad_replies`, `full_download_sha1_mismatch_errors`, `partial_range_not_verified`, `exact_length_range_is_verified`, `large_file_sha1_verified_when_present`, `gzip_content_encoding_not_decoded`, `midstream_failure_resumes_at_offset`, `resume_without_file_id_surfaces_error`, `download_refreshes_once_on_401`, `download_404_is_not_found`, `assert_send_download_stream`, `drop_cancels_request`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/files_download_content.rs` filled; `cargo run` (simulator) reports `files-download-content` PASS (not PENDING).

If not green after 3 attempts: file issue "files-download-content: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/files_download_content.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("files-download-content")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `files-download-content` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
