---
type: Plan
title: "Reading file metadata without downloading"
description: "Files, order of work and green condition for info-by-id and info-by-name metadata reads."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-metadata/spec.md
---

# Plan: Reading file metadata without downloading (from intent.md and spec.md)
Wave: 1. Depends on: foundation (Wave 0).

## Files that change
- `src/files/` (`Files::info_by_id`, `Files::info_by_name`, `FileInfo`, state enum, SSE metadata subset)
- `src/types/` (`FileInfo`, extensible state enum, `serverSideEncryption` wire struct that drops any `customerKey`)
- `tests/files_metadata.rs`
- `tests/fixtures/v4/` (verbatim `b2_get_file_info` response, a `b2_list_file_names` single-entry response, an SSE-C file response with a seeded `customerKey` marker, a large file with `contentSha1: "none"`)
- `../rust-sdk-demo/src/capabilities/files_metadata.rs`
- `.changes/unreleased/` (changie fragment)

## Order of work
1. Add fixtures and a failing `info_by_id_parses_v4_fixture` (R1).
2. Implement `info_by_id`: POST `b2_get_file_info` on `/b2api/v4/` with `fileId`; parse `fileId`, `fileName`, `bucketId`, `contentLength`, `contentType`, `contentSha1`, `contentMd5`, `fileInfo`, `uploadTimestamp`, `action` (R1).
3. Model `contentSha1: "none"` as absent and expose `large_file_sha1` from custom info separately (R3). Test: `large_file_sha1_distinct_from_content_sha1`.
4. Extensible state enum (`start`, `upload`, `copy`, `hide`, `folder`, catch-all preserving the raw string) (R4). Test: `state_enum_preserves_unknown`.
5. Implement `info_by_name` as a single `b2_list_file_names` call (`bucketId`, `maxFileCount: 1`, `startFileName` and `prefix` both equal to the name); accept the first entry only if its `fileName` equals the name exactly and convert that list entry directly into `FileInfo` with no second call; empty name returns not-found with zero requests; missing name, hidden name and prefix-only match return a classified not-found (R2). Test: `info_by_name_exact_match_and_not_found` (prefix-collision, hidden name, empty name cases).
6. SSE handling: neither info call sends any `X-Bz-Server-Side-Encryption-*` header and no SSE-C key is accepted or sent on info calls; parse `serverSideEncryption` into mode, algorithm and `customerKeyMd5` only; a server error for an SSE-C file surfaces classified (R5). Tests: `info_sends_no_sse_headers`, `sse_c_file_metadata_has_md5_only`.
7. Drop any `customerKey` in a response so it never appears in `Debug`, `Display`, errors or tracing (R6). Test: `sse_c_key_canary`.
8. Custom file info returned as a string map exactly as delivered; encryption, retention and legal-hold optional with the `isClientAuthorizedToRead` envelope preserved (unreadable is not unset) (R7). Test: `file_info_roundtrip_and_optional_fields`.
9. Assert only the info call is recorded and no body request is made (R8); expired-token 401 refreshes once through the shared gate (R9). Tests: `no_body_transfer`, `info_refreshes_once_on_expired_token`.
10. Compile-time `assert_send` test inside `tokio::spawn`; `#[non_exhaustive]` on `FileInfo` (R10).
11. Rustdoc; changie fragment; fill the demo stub.

## Risks
- Spec Area of concern 1: prefix-versus-exact matching in by-name lookup can return the wrong file. The R2 test must include a name that is a prefix of another name; the exact-equality check on the first entry is the guard.
- Spec Area of concern 2: treating `contentSha1: none` as a real checksum breaks integrity checks on large files (R3).
- A `customerKey` leaking from a response is a secret-exposure defect (R6); the canary test is mandatory.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `info_by_id_parses_v4_fixture`, `info_by_name_exact_match_and_not_found`, `large_file_sha1_distinct_from_content_sha1`, `state_enum_preserves_unknown`, `info_sends_no_sse_headers`, `sse_c_file_metadata_has_md5_only`, `sse_c_key_canary`, `file_info_roundtrip_and_optional_fields`, `no_body_transfer`, `info_refreshes_once_on_expired_token`, plus the R10 `assert_send` test.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/files_metadata.rs` filled; `cargo run` (simulator) reports `files-metadata` PASS (not PENDING).

If not green after 3 attempts: file issue "files-metadata: <blocker>", mark the stub Skipped with the issue link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/files_metadata.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("files-metadata")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `files-metadata` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
