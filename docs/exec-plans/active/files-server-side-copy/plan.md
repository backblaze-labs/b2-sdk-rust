---
type: Plan
title: "Server-side copy of files and ranges"
description: "Files, order of work and green condition for b2_copy_file and b2_copy_part with range, metadata directive and SSE-C re-keying."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-server-side-copy/spec.md
---

# Plan: Server-side copy of files and ranges

Source: [intent](../../../product-specs/features/files-server-side-copy/intent.md) and [spec](../../../product-specs/features/files-server-side-copy/spec.md), which define R1–R10.

Wave: 2. Depends on: foundation (Wave 0), enc-sse-c foundation for the `SseCKey` constructor and redaction.

## Files that change

- `src/files/copy.rs` (new): `copy`, `copy_part`, typed byte range, metadata directive (`Copy`/`Replace`), SSE-C source and destination handling.
- `src/files/mod.rs`: declare `copy` and expose `files().copy` and `copy_part`.
- `src/types/`: request/response types for `b2_copy_file` and `b2_copy_part`.
- `src/error.rs`: only the `source_too_large` message extension (R9); no new `ErrorKind`.
- `tests/files_server_side_copy.rs` (new): offline tests against `MockTransport`, plus one `#[ignore]`d live re-key test.
- `tests/fixtures/v4/`: `b2_copy_file`/`b2_copy_part` bodies and responses, `source_too_large`, 404, 401.
- `.changes/unreleased/`: changie fragment.
- `../rust-sdk-demo/src/capabilities/files_server_side_copy.rs`: fill the stub for capability `files.server_side_copy`.

## Order of work

1. Failing tests first for the request body: `sourceFileId`, `fileName`, `destinationBucketId` always sent; empty destination rejected (R1).
2. Destination name validation: non-empty UTF-8, at most 1,024 bytes (R2).
3. Typed inclusive byte range sent as `bytes=a-b`; reject `a > b` and unparsable values locally (R3).
4. Metadata directive: default `COPY` sends no `contentType`/`fileInfo`; `Replace` requires content type and always sends the full `fileInfo` map (`{}` when empty); reject `COPY` with content type or info and unknown directives (R4, R5).
5. SSE-C: source as `sourceServerSideEncryption` object, destination as `destinationServerSideEncryption`; re-key finds the `sse_c_key_id` field name case-insensitively, compares ID values exactly, and swaps or removes IDs via `REPLACE` using the extra `b2_get_file_info`; reject a conflicting caller-supplied ID, same key ID keeps `COPY`, empty source content type errors; when only a source SSE-C key with an ID is supplied, look up source info and remove the stale ID via REPLACE. Wrong key length is rejected (R6). Add mixed-case and source-only tests.
6. Redaction of keys and MD5 including request-body logging (R7).
7. `copy_part` has a distinct range-only `CopyPartOptions`, so metadata and SSE-C options cannot be ignored. The primitive: `sourceFileId`, `largeFileId`, `partNumber` (1..=10,000 checked locally) and optional range; validate the response `fileId`, `partNumber`, positive length at most 5,000,000,000 and non-empty SHA-1; keep the interface stable because `large-compose-mixed` depends on it (R8).
8. `source_too_large` maps to `ErrorKind::Api` with an extended message pointing to `large-compose-mixed` (R9).
9. Single coalesced 401 refresh, 404 as `ErrorKind::Api` with `status() == 404`, test the separate retry matrices: non-idempotent copy_file retries only pre-send transport errors and 408/429/503, not 500/502/504 or read timeouts; idempotent copy_part retries the full transient set, including 500. Docs state retried copies can leave another version (R10).
10. Add the changie fragment; fill the demo stub; run the green condition below.

## Test boundaries and expected values

Each test uses the named requirement in the [copy spec](../../../product-specs/features/files-server-side-copy/spec.md) as its expected-value source; fixtures are offline and do not prove live behavior.

| Test | Catches | Does not cover | Source |
| --- | --- | --- | --- |
| `copy_always_sends_destination_bucket` | Required destination field | Name validity | R1 |
| `copy_empty_destination_rejected` | Empty destination rejected locally | Server validation | R1 |
| `copy_name_validation` | Empty and oversized UTF-8 name | Destination bucket | R2 |
| `copy_range_inclusive_and_malformed` | Inclusive range and invalid bounds | Returned bytes | R3 |
| `copy_metadata_directive_copy_vs_replace` | Correct directive and fields | Service storage | R4 |
| `copy_with_copy_and_info_rejected` | COPY with metadata rejected | REPLACE validity | R4 |
| `replace_requires_content_type` | Missing type rejected | Content type semantics | R4 |
| `replace_empty_info_sends_empty_object` | Empty replacement map is sent | Service storage | R4 |
| `replace_info_oversize_surfaces_server_error` | Service 400 retained | Local size enforcement | R5 |
| `copy_sse_c_source_and_rekey_bodies` | Source and destination encryption JSON | Live decryption | R6 |
| `copy_sse_c_wrong_key_length` | Invalid key length rejected | Key secrecy | R6 |
| `copy_rekey_swaps_key_id_via_replace` | Rekey changes ID and preserves info | Live rekey | R6 |
| `copy_source_only_key_removes_id` | Source-only SSE-C removes stale ID via REPLACE | Live rekey | R6 and b2sdk copy behavior |
| `copy_rekey_key_id_case_insensitive` | Mixed-case ID swap/removal and conflict rejection | Live storage | R6 and `docs/b2-contracts.md` |
| `copy_rekey_same_id_keeps_copy` | Equal key ID keeps COPY | Key equivalence | R6 |
| `copy_rekey_empty_source_content_type_errors` | Missing source type rejected | Other metadata | R6 |
| `copy_sse_c_canary_not_leaked` | Key and fingerprint absent from diagnostics | External logging | R7 |
| `copy_part_body_and_part_number_bounds` | Part request and number bounds | Response validation | R8 |
| `copy_part_inconsistent_response_errors` | Invalid returned part identity/size/hash rejected | Part contents | R8 |
| `copy_too_large_maps_to_typed_error` | `source_too_large` hint and classification | Local size precheck | R9 |
| `copy_refreshes_once_on_401` | Expired token refreshes once | Concurrent refresh | R10 |
| `copy_source_404_not_found` | Source 404 classification | Other status codes | R10 |
| `copy_retry_only_retryable` | Exact file/part HTTP retry matrices, including file 500 and part 500 | Transport failures and live timing | R10, `src/retry/mod.rs` and `docs/b2-contracts.md` |
| `copy_does_not_retry_unknown_outcome_transport_failure` | Unknown-outcome failure is not replayed for a copy | Live timing | R10 and retry policy |

- **Simulator endpoint work:** Implement `b2_copy_file` and `b2_copy_part` against stored source bytes and unfinished multipart state. Apply inclusive ranges, COPY versus REPLACE metadata, destination bucket, and the existing SSE-C key verification and encryption metadata rules; use normal stored-version and part paths so subsequent list/download/finish sees the copied data. Return documented 404 `not_found`, 416 `range_not_satisfiable`, 400 `source_too_large` or `bad_request` as applicable before changing destination state.
- Add failing tests for whole/ranged copies, replacement metadata, copy-part ordering, wrong/missing SSE-C key and invalid source/range without mutation; enable simulator demo checks using locally uploaded fixtures. Sources: [copy file](https://www.backblaze.com/apidocs/b2-copy-file), [copy part](https://www.backblaze.com/apidocs/b2-copy-part), and R1–R10.

## Risks

- Spec area 1: replace-metadata drops omitted info keys instead of merging; docs and R4 tests pin it.
- Spec area 2: re-keying is not covered live by the offline suite; the `#[ignore]`d live test is not a build blocker (R6).
- Spec area 3: the extra `b2_get_file_info` on a re-key copy adds a call and a race with a changing source (R6).

## Done — green condition (ALL hold before the next feature)

- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `copy_always_sends_destination_bucket`, `copy_empty_destination_rejected`, `copy_name_validation`, `copy_range_inclusive_and_malformed`, `copy_metadata_directive_copy_vs_replace`, `copy_with_copy_and_info_rejected`, `replace_requires_content_type`, `replace_empty_info_sends_empty_object`, `replace_info_oversize_surfaces_server_error`, `copy_sse_c_source_and_rekey_bodies`, `copy_sse_c_wrong_key_length`, `copy_rekey_swaps_key_id_via_replace`, `copy_rekey_key_id_case_insensitive`, `copy_source_only_key_removes_id`, `copy_rekey_same_id_keeps_copy`, `copy_rekey_empty_source_content_type_errors`, `copy_sse_c_canary_not_leaked`, `copy_part_body_and_part_number_bounds`, `copy_part_inconsistent_response_errors`, `copy_too_large_maps_to_typed_error`, `copy_refreshes_once_on_401`, `copy_source_404_not_found`, `copy_retry_only_retryable`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/files_server_side_copy.rs` filled; `cargo run` (simulator) reports `files-server-side-copy` PASS (not PENDING).


## If the green condition fails

If not green after 3 attempts: file issue "files-server-side-copy: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/files_server_side_copy.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("files-server-side-copy")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `files-server-side-copy` with
**every** subcheck `PASS` (not a single stub flip). The existing `MockTransport` unit tests remain required alongside this simulator-backed demo.
