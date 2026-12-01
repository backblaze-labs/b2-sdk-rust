---
type: Plan
title: "Download a file version by file ID"
description: "Files, order of work and green condition for exact-version download by file ID with SSE-C support."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-download-by-id/spec.md
---

# Plan: Download a file version by file ID

Source: [intent](../../../product-specs/features/files-download-by-id/intent.md) and [spec](../../../product-specs/features/files-download-by-id/spec.md).

Wave: 2. Depends on: foundation (Wave 0), files-download-content (shared `DownloadReader` and `validate_range_reply`), the minimal `SseCustomerKey` foundation introduced by this feature and extended by enc-sse-c in Wave 3.

## Files that change

- `src/files/download.rs`: add `download_by_id` as a second entry point into the existing `DownloadReader` path; expose `DownloadOptions::sse_customer_key(SseCustomerKey)` and apply the key to by-name and by-ID requests. No second validator. Include a compiling encrypted-download rustdoc example and typed error handling guidance.
- `src/files/mod.rs`: expose `files().download_by_id`.
- `src/encryption.rs`: introduce publicly accessible `b2_sdk::encryption::SseCustomerKey` as specified by enc-sse-c, including 32-byte validation, zeroization, redaction and sensitive header derivation; Wave 3 extends this same type.
- `Cargo.toml`: add secrecy 0.10.3 and zeroize 1.9.2 for key ownership/zeroization, md-5 0.11.0 for the protocol checksum, and base64 0.23.1 for wire encoding.
- `src/error.rs`, `src/transport/host.rs` and a shared redaction helper: sanitize by-ID and resume failures; use a fixed status message for non-JSON bodies and remove the file ID, URL, key and fingerprint from diagnostics while preserving status and B2 code.
- `src/client.rs`: thread the optional sensitive header set through `download_response` and `download_with_retry` and retain it in the reader for every refresh and resume.
- `tests/files_download_by_id.rs` (new): offline tests against `MockTransport`.
- `tests/fixtures/v4/`: by-ID 200/206, 404, 401 `expired_auth_token`, SSE-C 400 missing key and 403 `access_denied` wrong key.
- `.changes/unreleased/`: changie fragment.
- `../rust-sdk-demo/src/capabilities/files_download_by_id.rs`: fill the stub for capability `files.download_by_id`.

## Order of work

1. Failing tests first for the by-ID happy path and exact query encoding; `FileId::new` is the non-empty validation boundary (R1, R2).
2. Expose `async fn download_by_id(&self, file_id: &FileId, opts: DownloadOptions) -> Result<DownloadReader, Error>`; issue the by-ID GET with query-escaped ID, raw session token and `Accept-Encoding: identity`. `FileId::new("")` rejects empty IDs before a request; test that boundary separately and assert the exact ID sent by the endpoint (R1, R2).
3. Route it through the shared `DownloadReader`; run the by-name range table against this entry point to prove range, 200/206 validation, gzip passthrough, SHA-1 and resume behave identically (R3).
4. SSE-C option: add the three customer-key headers on every request of the read, including ranged and resumed requests; the resumed request reuses the same ID and key (R4).
5. Reject keys that are not 32 bytes at the `SseCustomerKey` constructor (R5).
6. Missing/wrong customer key: preserve the status and `b2_code`, expose no response bytes, and append the fixed hint only when no key was supplied. Test 400 and documented 403 `access_denied` for a wrong key without retry (R6).
7. Redaction: key, key MD5, file ID and full URL absent from `Debug`, `Display`, errors and tracing; mark the headers sensitive. Test JSON messages that echo IDs, non-JSON bodies, invalid URLs and resume failures (R7).
8. 404 as `ErrorKind::Api` with `status() == 404`; single coalesced 401 refresh (R8).
9. Pinned-version test: two reads of the same ID after the name's visible version changes return the pinned bytes (R9).
10. Add the changie fragment; fill the demo stub; run the green condition below.

## Risks

- Spec area 1: by-name and by-ID must not diverge; a duplicated validator would let one accept a bad 206 (R3).
- Spec area 2: SSE-C keys are a secret boundary and the file ID is sensitive in logs (R4 to R7).
- Spec area 3: the missing-key error shape is unconfirmed by blazer or a live account; preserve actual service status; B2 documents 403 `access_denied` for a wrong key (R6).

## Done — green condition (ALL hold before the next feature)

- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `download_by_id_returns_stream_and_metadata`, `file_id_constructor_rejects_empty`, `download_by_id_sends_exact_id`, `by_id_shares_range_and_sha1_behavior`, `sse_c_headers_sent_on_download`, `sse_c_key_wrong_length_rejected`, `sse_c_required_but_missing_errors`, `sse_c_wrong_key_403_is_not_retried`, `sse_c_key_canary_not_leaked`, `by_id_error_redacts_file_id`, `by_id_404_is_not_found`, `by_id_refreshes_once_on_401`, `by_id_pinned_across_name_change`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/files_download_by_id.rs` filled; `cargo run` (simulator) reports `files-download-by-id` PASS (not PENDING).

If not green after 3 attempts: file issue "files-download-by-id: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/files_download_by_id.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("files-download-by-id")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `files-download-by-id` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
