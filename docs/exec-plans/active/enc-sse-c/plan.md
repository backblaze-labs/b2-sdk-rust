---
type: Plan
title: "SSE-C customer-key server-side encryption"
description: "Files, order of work, risks and green condition for SseCustomerKey, SSE-C wire placement, redaction, resume key IDs and re-key copy."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/enc-sse-c/spec.md
---

# Plan: SSE-C customer-key server-side encryption

The [intent](../../../product-specs/features/enc-sse-c/intent.md) and [spec](../../../product-specs/features/enc-sse-c/spec.md) define R1–R13.
Wave: 3. Extends the `SseCustomerKey` foundation introduced by `files-download-by-id` in Wave 2. Depends on: foundation (Wave 0); `enc-sse-b2` (shared `EncryptionRequest` and `Encryption` types, build first); `files-upload`, `files-download-content`, `files-download-by-id`, `large-multipart`, `large-resume`, `files-server-side-copy` (Waves 1-2) whose requests carry the key.

Secret handling is the dominant risk. The key, its base64 and hex, and its MD5 (a key fingerprint) must never appear in `Debug`, `Display`, errors, `tracing` or transport logs. Implement redaction (steps 3-5) before any wire placement, so no code path ever holds an unredacted key-bearing diagnostic.

## Files that change
- `src/encryption.rs` — `SseCustomerKey` (`secrecy::SecretBox<[u8; 32]>`, zeroize, manual redacting `Debug`), `KeyId`, header and JSON builders.
- `src/transport/` — sensitive header marking, name-based redaction in request/response diagnostics and the mock transport debug log.
- `src/files/upload.rs`, `download.rs`, `copy.rs` — per-operation key placement, `sse_c_key_id` file info, resume checks, re-key metadata.
- `src/types/` — response parsing drops an echoed `customerKey`; crate-private key MD5 with redacting `Debug`.
- `tests/encryption_sse_c.rs` — tests below; `tests/compile_fail/` (trybuild) for the three compile-fail cases.
- `tests/fixtures/v4/` — SSE-C file info, unfinished SSE-C large file with and without key MD5, wrong-key 403 `access_denied`, an error that echoes headers and one that echoes `customerKey` in JSON.
- `Cargo.toml` — `secrecy`, `zeroize`, MD5 and base64 crates only if not already present.
- `.changes/unreleased/` — changie fragment.
- `../rust-sdk-demo/src/capabilities/enc_sse_c.rs` — fill the stub.

## Order of work
1. `SseCustomerKey::new([u8; 32])` / `try_from(&[u8])` accepting exactly 32 bytes; `InvalidConfig` otherwise without echoing input; no `Default` (R1).
2. Header derivation inside the SDK: algorithm `AES256`, key base64 (standard, padded), key-MD5 as base64 of raw 16-byte MD5; no caller-supplied digest (R2).
3. Wrap in `SecretBox`, zeroize on drop; no `Serialize`, `Display` or derived `Debug`; manual `Debug` prints `SseCustomerKey([REDACTED])` (R3).
4. Mark the key and key-MD5 header values `set_sensitive(true)` on every request that carries them (R4).
5. Name-based redaction of diagnostics after JSON decoding: case-insensitive, any depth, after unescaping, for names containing `customerkey` once lowercased and stripped of `-`/`_`; response parsing drops an echoed `customerKey` (R12).
6. Wire placement table: three headers on `b2_upload_file`, `b2_upload_part` and download by name and by ID (GET and HEAD); JSON `serverSideEncryption` on `b2_start_large_file`; `sourceServerSideEncryption` / `destinationServerSideEncryption` on `b2_copy_file`; none on `b2_get_file_info` (metadata via `head_by_id` or `head_by_name` with an optional customer key); none when no key (R6).
7. Local rejection of SSE-C with SSE-B2 in one call, zero requests (R7).
8. `KeyId`: caller label, never key-derived, no derive API; reject empty or control-character labels and labels containing raw key bytes or the key's padded, unpadded or URL-safe base64, hex, MD5-base64 or MD5-hex representations; `key_id_validation` covers embedded and alternate encodings; store as `sse_c_key_id` file info; reject conflicting or case-variant caller entries and more than 10 entries (R8).
9. Large-file resume: require mode `SSE-C`/`AES256`, a key ID, equal `sse_c_key_id`, equal key MD5 when reported, and refuse an SSE-C unfinished file when no key is supplied; keep reported key MD5 crate-private with redacting `Debug` (R9).
10. Wrong or missing key on read: classified, non-retryable error; never retry without the headers (R10).
11. No client, writer or handle default key: key is per request and never retained (R11). Check that a reused client sends no customer-key headers after a keyed request; compile-fail checks are regression guards for the existing API, not tests that must fail upon reverting this feature.
12. Re-key copy: source key decrypts, destination key encrypts; on differing key ID use `REPLACE` metadata with source content type and file info, swap or remove `sse_c_key_id`; fail locally if content type is unknown (R13).
13. Canary test last: seed a recognizable synthetic key and independently derive fixed expected key, base64 (padded, unpadded, and URL-safe), hex and MD5 (base64 and hex) needles; run upload, download, copy, info and every error path, assert these forms occur zero times in `Debug`, `Display`, errors, `tracing` and mock debug log (R5).
14. Add the changie fragment and fill the demo stub. The simulator validates key checksums and matching keys for reads and parts with a private redacted fingerprint, but does not encrypt data. `simulator_sse_c_requires_matching_key_on_reads`, `simulator_sse_c_multipart_parts_require_original_key`, and `keyed_head_by_id_and_name_requires_the_customer_key` verify these paths.

## Risks
- Area of concern 1 (key leakage via `{:?}` of a request or error): redaction types, sensitive headers, name-based redaction and the canary (R3, R4, R5, R12).
- Area of concern 2 (resume with a reused key ID yields mixed-key parts, undetectable by B2): strict resume checks and docs (R9).
- Area of concern 3 (lost keys are unrecoverable): rustdoc states it; no key storage or escrow.
- Area of concern 4 (key MD5 leaks via response echo or log): redacted exactly like the key (R5, R12).
- Test fixtures and debug output must use a canary key only, never a real one; do not paste key material into the `make verify` output report.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output (it must contain no key material).
- These tests pass and each FAILS when reverted: `sse_c_key_length_enforced`, `sse_c_headers_known_answer`, `sse_c_debug_is_redacted`, `sse_c_headers_marked_sensitive`, `sse_c_canary_no_leak` (secret redaction: key, base64, hex and MD5 forms absent from all diagnostics), `sse_c_wire_on_single_start_and_parts`, `sse_c_headers_sent_on_download`, `sse_c_headers_are_used_for_by_name_downloads`, `keyed_head_by_id_and_name_requires_the_customer_key`, `get_file_info_sends_no_ssec_but_keyed_head_does`, `sse_c_with_sse_b2_rejected`, `key_id_validation`, `key_id_never_key_derived`, `upload_rejects_conflicting_key_id_info`, `upload_rejects_too_many_info_entries`, `resume_requires_same_key_id`, `resume_rejects_missing_key_id`, `resume_rejects_mismatched_key_md5`, `resume_rejects_ssec_file_without_key`, `wrong_key_download_error_classified`, `redaction_matches_decoded_field_names`, `response_parse_drops_echoed_customer_key`, `copy_rekey_swaps_key_id`, `copy_rekey_without_destination_id_removes_entry`.
- The existing `sse_customer_key_is_not_default_serializable_or_displayable` compile-fail guard covers R1/R3 (`tests/ui/sse_key_default.rs`, `sse_key_serialize.rs`, and `sse_key_display.rs`). Add `sse_c_default_rejected_at_compile_time` as a new `tests/ui` guard for the client builder; these guards are not expected to fail when this feature is reverted. Exercise `reused_client_does_not_retain_sse_c_headers` as an R11 runtime regression.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/enc_sse_c.rs` filled; `cargo run` (simulator) reports `enc-sse-c` PASS (not PENDING), and its output contains no key, base64 or MD5 of the demo key.
If not green after 3 attempts: file issue "enc-sse-c: <blocker>", mark the stub Skipped with the link, continue. Never weaken a redaction test to reach green.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/enc_sse_c.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("enc-sse-c")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `enc-sse-c` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
