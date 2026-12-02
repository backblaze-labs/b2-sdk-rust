---
type: Plan
title: "Inbound notification webhook verification"
description: "Files, order of work, risks and green condition for verify_signature, parse_events and verify_and_parse."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-inbound-webhook/spec.md
---

# Plan: Inbound notification webhook verification (from intent.md and spec.md)
Wave: 3. Depends on: foundation (Wave 0). Pure functions, no client or transport use; the signing secret is configured by `bucket-notification-rules`, which this feature does not need built first.

## Files that change
- `src/notifications.rs` — `verify_signature`, `parse_events`, `verify_and_parse`, `WebhookSecret`, `WebhookError`, `Event`, `EventType`, `EventNotification`, `MAX_WEBHOOK_BODY_SIZE`, the signature header name constant.
- `src/lib.rs` — re-exports.
- `Cargo.toml` — `hmac`, `sha2`, `subtle`/`hex` and `secrecy` only if not already present (no web-framework dependency).
- `tests/webhook.rs` — tests below, plus a doc-test with the caller's capped read.
- `tests/fixtures/v4/` — verbatim event-notification payload (all eleven fields), a batch with partial events, a delete with a size, and a zero-size hide marker, and unknown-field/unknown-type payloads.
- `.changes/unreleased/` — changie fragment.
- `../rust-sdk-demo/src/capabilities/bucket_inbound_webhook.rs` — fill the stub.

## Order of work
1. `WebhookSecret` wrapping `secrecy` with redacting `Debug`; `WebhookError::{InvalidSignature, EmptySecret, BodyTooLarge, InvalidPayload}` with no body, signature, secret or digest in any message (R4, R8, R9).
2. Header parser: exactly `v1=` plus 64 hex characters, upper-case hex accepted; every other form returns `InvalidSignature` before hashing (R2).
3. `verify_signature`: check order body size, empty secret, header form, digest; HMAC-SHA256 over raw body keyed with secret bytes verbatim; compare with `Mac::verify_slice` (constant time); one `InvalidSignature` variant for every mismatch (R1, R3, R4, R5).
4. `MAX_WEBHOOK_BODY_SIZE = 1_048_576`; exactly the limit accepted, limit+1 `BodyTooLarge` in both `verify_signature` and `parse_events` (R5).
5. `parse_events`: `{ "events": [...] }` into ordered `Vec<Event>` with the eleven fields, per-event defaults, `object_size` and `object_version_id` optional, strict failures to `InvalidPayload` (missing/null/non-array `events`, non-object top level, empty or truncated body, trailing data, wrong types, out-of-range integers), unknown fields ignored, `EventType::Unknown(String)` preserved (R7).
6. `verify_and_parse`: verify first, never call the parser on failure (R6).
7. Export the header name constant; types `Send + Sync`; rustdoc with the capped-read example and the dedupe-on-`eventId` and replay caveat (R10).
8. Add the changie fragment and fill the demo stub (simulator signs a payload with a demo secret, then verifies and parses it, and rejects a tampered body).

## Risks
- Area of concern 1 (non-constant-time compare or parse-before-verify allows forgery): `verify_slice` only, ordering test (R1, R6).
- Area of concern 2 (replays and duplicates pass verification): documented caller duty; not solved in the SDK (R10 docs).
- Area of concern 3 (failure reason as an oracle): a single `InvalidSignature` variant for header and digest failures (R2, R3).
- Use a canary secret in tests and the demo; never print a real secret or the computed digest.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `verify_known_answer`, `verify_uses_constant_time_compare`, `verify_rejects_malformed_header`, `verify_accepts_uppercase_hex`, `verify_rejects_mismatch`, `verify_rejects_wrong_secret`, `verify_rejects_reserialized_json`, `empty_secret_rejected`, `body_limit_boundary`, `size_checked_before_secret_and_header`, `parse_not_attempted_on_bad_signature`, `parse_verbatim_fixture`, `parse_batch_partial_events_and_delete_without_size`, `parse_empty_events_array_ok`, `parse_rejects_missing_or_null_events_and_bad_types`, `parse_unknown_event_type_and_fields_tolerated`, `parse_error_has_no_body_or_secret`, `webhook_secret_debug_redacted`, `webhook_canary_no_leak`, `webhook_types_send_sync`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/bucket_inbound_webhook.rs` filled; `cargo run` (simulator) reports `bucket-inbound-webhook` PASS (not PENDING).
If not green after 3 attempts: file issue "bucket-inbound-webhook: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/bucket_inbound_webhook.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("bucket-inbound-webhook")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `bucket-inbound-webhook` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.


## Verification details

The [spec](../../../product-specs/features/bucket-inbound-webhook/spec.md) defines R1–R10; fixture
paths above are planned files. The [B2 event reference](https://www.backblaze.com/docs/cloud-storage-event-notifications-reference-guide)
states that deletes have non-null sizes and hide markers have size zero. Missing `objectSize` is
tolerated as a partial event but does not identify its event type.

Behavioral tests cannot prove timing safety. Require `Mac::verify_slice` from the HMAC library and
a focused source-contract test that fails if that call is replaced; this is a regression guard, not
a proof of constant-time execution. Review the cryptographic boundary and dependency separately.
The public module is gated behind `unstable-data-plane`; document bounded reads, raw-byte input,
replay/deduplication and the redacted error contract.
