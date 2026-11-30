---
type: Spec
title: "Inbound notification webhook verification"
description: "Numbered requirements and design for verifying and parsing incoming B2 event-notification webhooks."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-inbound-webhook/intent.md
---

# Spec: Inbound notification webhook verification
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `bucket.inbound_webhook`.

## What it does
Provides pure functions to authenticate and decode an incoming event-notification webhook:
`verify_signature(raw_body, signature_header, secret)`, `parse_events(raw_body)` and
`verify_and_parse(raw_body, signature_header, secret)`. Verification checks the `v1=` prefix and a
64-character hex HMAC-SHA256 of the raw body, keyed with the signing secret, in constant time. Parsing
returns typed events.

## What it does not do
No HTTP server, route or framework adapter (the caller reads the body, capped, and passes the bytes); no
deduplication (delivery is at-least-once, so the application dedupes on `EventID`); no rule registration
(that is `bucket-notification-rules`); no replay-window or timestamp policy beyond what the application
adds; no secret storage; no retry policy.

## Limits & caveats
The signature covers the exact raw bytes: re-serialized JSON will not verify. Bodies over 1 MiB
(1,048,576 bytes) are rejected. The header must carry exactly `v1=` followed by 64 hex characters
(case-insensitive hex accepted). An empty secret is rejected. A valid signature proves origin, not freshness
or uniqueness, so duplicates and replays remain possible.

Sources: Go SDK usage guide, "Verify incoming webhook signatures"; B2 event notifications documentation.

## Requirements

- **R1.** `verify_signature` MUST compute HMAC-SHA256 over the unmodified raw body with the secret and
  compare it to the 32 decoded header bytes using a constant-time comparison. — Verify:
  `verify_known_answer` with a fixed body, secret and independently computed digest, and
  `verify_uses_constant_time_compare` (the compare goes through `subtle`/`hmac::verify_slice`).
- **R2.** The header MUST be exactly `v1=` plus 64 hex characters; a missing header, wrong prefix (`V1=`,
  `v2=`), wrong length, non-hex or extra whitespace MUST return `WebhookError::InvalidSignature` without
  hashing the body. — Verify: `verify_rejects_malformed_header` over a table of bad headers.
- **R3.** A well-formed header whose digest does not match MUST return `InvalidSignature`; a body mutated by
  one byte or re-serialized JSON MUST fail. — Verify: `verify_rejects_mismatch` and
  `verify_rejects_reserialized_json`.
- **R4.** An empty secret MUST return `WebhookError::EmptySecret` for every function. — Verify:
  `empty_secret_rejected`.
- **R5.** A body longer than `MAX_WEBHOOK_BODY_SIZE` (1,048,576 bytes) MUST return
  `WebhookError::BodyTooLarge` from `verify_signature` and `parse_events` before hashing or parsing; a body
  of exactly the limit MUST be accepted. — Verify: `body_limit_boundary` at limit and limit+1.
- **R6.** `verify_and_parse` MUST verify first and MUST NOT invoke the parser when verification fails. —
  Verify: `parse_not_attempted_on_bad_signature` using a body that would fail JSON parsing and asserting the
  error is `InvalidSignature`, not a parse error.
- **R7.** `parse_events` MUST return `Vec<Event>` with `event_id`, `event_type`, `event_timestamp`,
  `bucket_id`, `bucket_name`, `object_name`, `object_size`, `object_version_id` and `account_id` as present
  in the payload; unknown fields and unknown `event_type` strings MUST be preserved or tolerated (an
  `Unknown(String)` event type) and MUST NOT fail the parse. — Verify: `parse_verbatim_fixture` and
  `parse_unknown_event_type_and_fields_tolerated`.
- **R8.** Malformed JSON MUST return `WebhookError::InvalidPayload` that does not include the body, the
  signature or the secret. — Verify: `parse_error_has_no_body_or_secret` using a canary marker.
- **R9.** The signing secret type MUST redact itself in `Debug`; no error or log MUST contain the secret or
  the computed digest. — Verify: `webhook_secret_debug_redacted` and `webhook_canary_no_leak`.
- **R10.** All functions MUST be synchronous, allocation-bounded by the 1 MiB cap, and the types
  `Send + Sync`. — Verify: `webhook_types_send_sync` and a doc-test showing the caller's capped read.

## Design (Rust, async)

The module is pure and runtime-free, so it is usable from any async framework: the caller reads the request
body with its own size cap (the doc example shows `Content-Length` and streaming caps) and calls the
functions on the resulting bytes. `hmac` and `sha2` provide HMAC-SHA256; hex decoding is hand-rolled or
`hex`, and the comparison uses `Mac::verify_slice`. `WebhookSecret` wraps the secret in `secrecy`. Event
types are `#[non_exhaustive]` serde structs with a catch-all event-type variant. The header name constant
`X-Bz-Event-Notification-Signature` is exported. Deduplication is documented as the caller's duty keyed on
`event_id`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Verify before parse, over raw bytes | R1, R3, R6 |
| Constant-time, strict header, empty secret | R1, R2, R4 |
| 1 MiB cap | R5 |
| Caller dedupes EventID | scope boundary, R10 docs |
| Secret redacted, no heavy deps | R8, R9, Design |

## Open questions from the intent

- Framework adapters: resolved, none; core functions only. (R10)
- Schema forward compatibility: resolved, tolerate unknown fields and event types. (R7)

## Areas of concern

1. Signature verification is a security boundary: a non-constant-time compare or parse-before-verify would
   allow forgery. Owner: Applied AI / security reviewer. Covered by R1, R6.
2. Replays and duplicate deliveries pass verification; applications that skip deduplication will double
   process. The docs call this out. Owner: Applied AI.
