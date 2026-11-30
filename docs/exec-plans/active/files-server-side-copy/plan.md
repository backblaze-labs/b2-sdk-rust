---
type: Plan
title: "Server-side copy of files and ranges"
description: "Files, order of work and green condition for b2_copy_file and b2_copy_part with range, metadata directive and SSE-C re-keying."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-server-side-copy/spec.md
---

# Plan: Server-side copy of files and ranges (from intent.md and spec.md)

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
5. SSE-C: source as `sourceServerSideEncryption` object, destination as `destinationServerSideEncryption`; re-key swaps key ID via `REPLACE` using the extra `b2_get_file_info`, same key ID keeps `COPY`, empty source content type errors; wrong key length rejected (R6).
6. Redaction of keys and MD5 including request-body logging (R7).
7. `copy_part` primitive: `sourceFileId`, `largeFileId`, `partNumber` (1..=10,000 checked locally) and optional range; validate the response `fileId`, `partNumber`, positive length at most 5,000,000,000 and non-empty SHA-1; keep the interface stable because `large-compose-mixed` depends on it (R8).
8. `source_too_large` maps to `ErrorKind::Api` with an extended message pointing to `large-compose-mixed` (R9).
9. Single coalesced 401 refresh, 404 as `ErrorKind::Api` with `status() == 404`, retry only retryable codes (5 tries), docs state retried copies can leave another version (R10).
10. Add the changie fragment; fill the demo stub; run the green condition below.

## Risks

- Spec area 1: replace-metadata drops omitted info keys instead of merging; docs and R4 tests pin it.
- Spec area 2: re-keying is not covered live by the offline suite; the `#[ignore]`d live test is not a build blocker (R6).
- Spec area 3: the extra `b2_get_file_info` on a re-key copy adds a call and a race with a changing source (R6).

## Done — green condition (ALL hold before the next feature)

- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `copy_always_sends_destination_bucket`, `copy_empty_destination_rejected`, `copy_name_validation`, `copy_range_inclusive_and_malformed`, `copy_metadata_directive_copy_vs_replace`, `copy_with_copy_and_info_rejected`, `replace_requires_content_type`, `replace_empty_info_sends_empty_object`, `replace_info_oversize_surfaces_server_error`, `copy_sse_c_source_and_rekey_bodies`, `copy_sse_c_wrong_key_length`, `copy_rekey_swaps_key_id_via_replace`, `copy_rekey_same_id_keeps_copy`, `copy_rekey_empty_source_content_type_errors`, `copy_sse_c_canary_not_leaked`, `copy_part_body_and_part_number_bounds`, `copy_part_inconsistent_response_errors`, `copy_too_large_maps_to_typed_error`, `copy_refreshes_once_on_401`, `copy_source_404_not_found`, `copy_retry_only_retryable`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/files_server_side_copy.rs` filled; `cargo run` (simulator) reports `files-server-side-copy` PASS (not PENDING).

If not green after 3 attempts: file issue "files-server-side-copy: <blocker>", mark the stub Skipped with the link, continue.

## Simulator support (overrides the demo clause above)

The B2 endpoint(s) this capability uses return `501 unsupported_operation` in the in-crate simulator
(`client-simulator`), so a simulator-backed demo `PASS` is **not reachable**. The green condition for this
capability is therefore satisfied by the **unit tests above (MockTransport scripts the responses) + `make
verify`**. The demo stub `../rust-sdk-demo/src/capabilities/<mod>.rs` is implemented but returns
`Skipped("simulator does not implement this endpoint — covered by unit tests; run live to exercise end to end")`,
**not** `PASS` and **not** `PENDING`. A live (`B2_DEMO_MODE=live`) run exercises it end to end.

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
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
