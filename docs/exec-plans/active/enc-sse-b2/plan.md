---
type: Plan
title: "SSE-B2 server-side encryption"
description: "Files, order of work, risks and green condition for SSE-B2 on upload, large file, copy and bucket default."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/enc-sse-b2/spec.md
---

# Plan: SSE-B2 server-side encryption (from intent.md and spec.md)
Wave: 3. Depends on: foundation (Wave 0); `bucket-crud`, `files-upload` (Wave 1), `large-multipart`, `large-resume`, `files-server-side-copy` (Wave 2) whose request builders this feature extends. `enc-sse-c` shares the `EncryptionRequest` enum, so build this first.

## Files that change
- `src/encryption.rs` — `SseB2`, shared `EncryptionRequest` (`SseB2 | SseC(SseCustomerKey)`), local conflict check, `DefaultServerSideEncryption`.
- `src/types/`, `src/files/mod.rs` (core-types and file metadata) — `Encryption`, `EncryptionAlgorithm` (`Aes256`, `Unknown(String)`), `serverSideEncryption` / `defaultServerSideEncryption` parsing.
- `src/files/upload.rs`, `src/files/copy.rs` — header on `b2_upload_file`, body field on `b2_start_large_file` and `b2_copy_file`; none on `b2_upload_part`; resume check.
- `src/buckets/mod.rs` — `defaultServerSideEncryption` on create and update.
- `tests/enc_sse_b2.rs`, `tests/files_server_side_copy.rs`, and `tests/large_resume.rs` — tests below.
- `tests/fixtures/v4/` — file-info with and without encryption, null-mode value, bucket default envelope (verbatim), an encryption-bearing 400.
- `.changes/unreleased/` — changie fragment.
- `../rust-sdk-demo/src/capabilities/enc_sse_b2.rs` — fill the stub.

## Order of work
1. `EncryptionAlgorithm::Aes256` serializing to `AES256` with `Unknown(String)`; retain unknown values for read-back serialization; request builders accept only `SseB2`/`SseCustomerKey`, and `DefaultServerSideEncryption::try_from` rejects unknown values with `ErrorKind::InvalidConfig` before request construction (R1).
2. `Encryption::{None, SseB2, SseC, Unknown}` read parsing; retain `EncryptionMetadata` as the wire wrapper around the typed mode/algorithm, retain and deprecate its old mode and algorithm fields, and keep its private redacted SSE-C key fingerprint. Retype `FileInfo.server_side_encryption`, bucket default response and bucket create/update request fields consistently, and document public-field migrations in a breaking-change fragment; missing, null or empty mode maps to `None`; bucket default envelope with unauthorized or null-mode mapping to no default (R6).
3. `SseB2` upload option: header `X-Bz-Server-Side-Encryption: AES256` on `b2_upload_file`; body `serverSideEncryption` on `b2_start_large_file`; nothing on `b2_upload_part`; nothing when unset (R2).
4. Per-upload encryption overrides the bucket default; no writer/client encryption default exists in this SDK yet (R5).
5. Bucket create/update `defaultServerSideEncryption`, constructible only as SSE-B2/AES256, omitted when unset and never re-sent unless changed (R3).
6. `EncryptionRequest` enum plus local `ErrorKind::InvalidConfig` when both SSE-B2 and an SSE-C key reach one builder call, zero requests sent (R4).
7. Resume: reject on mode or algorithm mismatch, and when the unfinished file does not report them (R7).
8. `b2_copy_file` destination as `destinationServerSideEncryption` (R10).
9. Error classification with no mode fallback or retry (R8); `Clone + Debug + Send + Sync` on option types (R9).
10. Rustdoc: omission means bucket default, not "no encryption".
11. Add the changie fragment and fill the demo stub. The simulator must store and enforce SSE-B2 mode/algorithm and bucket inheritance; use separate scripted B2 error fixtures for service-error classification. Simulator PASS is required and does not claim cryptographic encryption or live-B2 validation.

## Risks
- Area of concern 1 (header form vs JSON form drift silently skips encryption): wire tests per operation assert header versus body (R2, R3).
- Area of concern 2 (omission assumed to disable encryption): rustdoc and no "none" option exposed.
- Touches upload, large-file, copy and bucket modules from earlier waves; rerun their suites.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `algorithm_wire_string`, `algorithm_unknown_roundtrip`, `unknown_algorithm_rejected_for_bucket_default`, `upload_sends_sse_b2_header`, `start_large_file_body_has_sse_b2_and_parts_do_not`, `no_option_sends_no_encryption`, `bucket_default_sse_b2_body_and_omission`, `bucket_update_omits_default_when_unset`, `sse_b2_and_sse_c_conflict_rejected`, `per_upload_encryption_overrides_bucket_default`, `file_info_encryption_parsing`, `bucket_default_encryption_envelope_parsing`, `resume_sse_b2_mismatched_encryption_rejected`, `resume_sse_b2_unverifiable_encryption_rejected`, `encryption_error_classified_no_mode_fallback`, `sse_b2_types_send_sync`, `copy_body_has_destination_sse_b2`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/enc_sse_b2.rs` filled; `cargo run` (simulator) reports `enc-sse-b2` PASS (not PENDING).
If not green after 3 attempts: file issue "enc-sse-b2: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/enc_sse_b2.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("enc-sse-b2")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `enc-sse-b2` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
