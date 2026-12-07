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

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Local signature and event vectors passed in live mode, including `verify_and_parse`.
End-to-end webhook delivery remains unverified.
[Demo evidence](../../live-verification.md#client-behavior-and-inbound-webhooks).

## What it does
Provides pure functions to authenticate and decode an incoming event-notification webhook:
`verify_signature(raw_body, signature_header, secret)`, `parse_events(raw_body)` and
`verify_and_parse(raw_body, signature_header, secret)`. Verification checks the `v1=` prefix and a
64-character hex HMAC-SHA256 of the raw body, keyed with the signing secret bytes verbatim, in constant time.
Parsing returns typed events from the `{ "events": [...] }` payload.

## What it does not do
No HTTP server, route or framework adapter (the caller reads the body, capped, and passes the bytes); no
deduplication (delivery is at-least-once, so the application dedupes on `eventId`); no rule registration
(that is `bucket-notification-rules`); no replay-window or timestamp policy beyond what the application
adds (B2 specifies no freshness window); no secret storage; no retry policy.

## Limits & caveats
The signature covers the exact raw bytes: re-serialized JSON will not verify. Bodies over 1 MiB
(1,048,576 bytes) are rejected; exactly 1 MiB is accepted. The header, delivered as
`X-Bz-Event-Notification-Signature`, must carry exactly `v1=` followed by 64 hex characters (upper or lower
case hex accepted; the prefix is case-sensitive; no surrounding whitespace; a single signature only). An
empty secret is rejected. A valid signature proves origin, not freshness or uniqueness, so duplicates and
replays remain possible.

Sources: Go SDK usage guide, "Verify incoming webhook signatures"; B2 event notifications documentation;
blazer `b2/webhook.go` and `b2/webhook_test.go`.

## Requirements

- **R1.** `verify_signature` MUST compute HMAC-SHA256 over the unmodified raw body, keyed with the secret's
  bytes as given (no base64 or hex decoding of the secret), and compare it to the 32 decoded header bytes
  using a constant-time comparison. — Verify: `verify_known_answer` with a fixed body, secret and
  independently computed digest, and `verify_uses_constant_time_compare` (the compare goes through
  `subtle`/`hmac::verify_slice`).
- **R2.** The header MUST be exactly `v1=` plus 64 hex characters; a missing or empty header, wrong prefix
  (`V1=`, `v2=`, no prefix), wrong length (empty, odd, short, long), non-hex, leading or trailing whitespace,
  multiple comma-separated signatures or an oversized value MUST return `WebhookError::InvalidSignature`
  without hashing the body. Upper-case hex MUST be accepted. — Verify: `verify_rejects_malformed_header` over
  a table of bad headers and `verify_accepts_uppercase_hex`.
- **R3.** A well-formed header whose digest does not match MUST return `InvalidSignature`; a body mutated by
  one byte, a wrong secret, or re-serialized JSON MUST fail. — Verify: `verify_rejects_mismatch`,
  `verify_rejects_wrong_secret` and `verify_rejects_reserialized_json`.
- **R4.** An empty secret MUST return `WebhookError::EmptySecret` from `verify_signature` and
  `verify_and_parse` (`parse_events` takes no secret). — Verify: `empty_secret_rejected`.
- **R5.** `verify_signature` MUST check, in this order: body size, empty secret, header form, digest. A body
  longer than `MAX_WEBHOOK_BODY_SIZE` (1,048,576 bytes) MUST return `WebhookError::BodyTooLarge` from
  `verify_signature` and `parse_events` before hashing or parsing; a body of exactly the limit MUST be
  accepted. — Verify: `body_limit_boundary` at limit and limit+1 for both functions, and
  `size_checked_before_secret_and_header`.
- **R6.** `verify_and_parse` MUST verify first and MUST NOT invoke the parser when verification fails (a
  Rust convenience; blazer exposes only the two separate functions, recommendation). — Verify:
  `parse_not_attempted_on_bad_signature` using a body that would fail JSON parsing and asserting the error
  is `InvalidSignature`, not a parse error.
- **R7.** `parse_events` MUST decode the payload object `{ "events": [ ... ] }` into
  `Vec<Event>` (or an `EventNotification { events }` wrapper), preserving order. Each `Event` has, with the
  wire name in parentheses: `account_id` (`accountId`), `bucket_id` (`bucketId`), `bucket_name`
  (`bucketName`), `event_id` (`eventId`), `event_timestamp` (`eventTimestamp`, integer milliseconds since the
  epoch, i64), `event_type` (`eventType`, for example `b2:ObjectCreated:Upload`,
  `b2:ObjectDeleted:Delete`), `event_version` (`eventVersion`, integer), `matched_rule_name`
  (`matchedRuleName`), `object_name` (`objectName`), `object_size: Option<i64>` (`objectSize`; `None` means absent, not a delete marker) and `object_version_id: Option<String>` (`objectVersionId`). Per-event fields that are
  absent MUST default (empty string, 0, `None`) rather than fail, as blazer does. An absent, null or
  non-array `events`, a non-object top level, an empty or truncated body, trailing data after the JSON value,
  a wrong-typed field (for example a string `eventTimestamp` or `objectSize`) or an out-of-range integer MUST
  fail with `InvalidPayload`; an empty `events` array is valid. Unknown top-level and per-event fields MUST
  be ignored, and an unknown `event_type` string MUST be preserved (an `EventType::Unknown(String)` variant
  alongside the known `b2:` types) without failing. — Verify: `parse_verbatim_fixture` (the full
  eleven-field event), `parse_batch_partial_events_and_delete_without_size`,
  `parse_empty_events_array_ok`, `parse_rejects_missing_or_null_events_and_bad_types`, and
  `parse_unknown_event_type_and_fields_tolerated`.
- **R8.** Malformed JSON MUST return `WebhookError::InvalidPayload` that does not include the body, the
  signature or the secret. — Verify: `parse_error_has_no_body_or_secret` using a canary marker.
- **R9.** The signing secret type MUST redact itself in `Debug`; no error or log MUST contain the secret or
  the computed digest. — Verify: `webhook_secret_debug_redacted` and `webhook_canary_no_leak`.
- **R10.** All functions MUST be synchronous, allocation-bounded by the 1 MiB cap, and the types
  `Send + Sync`; the header name constant `X-Bz-Event-Notification-Signature` MUST be exported and header
  lookup by the caller is case-insensitive per HTTP. — Verify: `webhook_types_send_sync` and a doc-test
  showing the caller's capped read.

## Design (Rust, async)

The module is pure and runtime-free, so it is usable from any async framework: the caller reads the request
body with its own size cap (the doc example shows `Content-Length` and streaming caps) and calls the
functions on the resulting bytes. `hmac` and `sha2` provide HMAC-SHA256; hex decoding is hand-rolled or
`hex`, and the comparison uses `Mac::verify_slice`. `WebhookSecret` wraps the secret in `secrecy`. Event
types are `#[non_exhaustive]` serde structs (camelCase on the wire) with `#[serde(default)]` per-event fields
and a catch-all event-type variant. Deduplication is documented as the caller's duty keyed on `event_id`.

## Blazer parity (verified against /tmp/blazer-main)

- Verified: header `X-Bz-Event-Notification-Signature` carries `v1=<hex HMAC-SHA256>` computed over the exact
  body with the rule's `hmacSha256SigningSecret` verbatim (`.sdkharness/tests/conformance/bucket.inbound_webhook`
  header comment; `b2/webhook.go` `VerifySignature`); exact lowercase `v1=` prefix, 64 hex characters,
  upper-case hex accepted, whitespace and multi-signature values rejected (`b2/webhook_test.go`
  `TestVerifySignatureRejectsMalformedHeader`); constant-time `hmac.Equal`; `MaxWebhookBodySize = 1 << 20`,
  limit accepted and limit+1 rejected, empty secret rejected, checks ordered size, secret, header
  (`b2/webhook.go`, `TestVerifySignatureRejectsEmptySecretAndOversizedBody`); payload shape and the eleven
  event field names, `objectSize` optional, `objectVersionId` optional (`b2/webhook.go` `EventNotification`,
  `Event`); missing, null or non-array `events` and bad field types rejected, `[]` accepted, unknown fields
  ignored, `ParseEvent` has no secret and does not authenticate (`b2/webhook.go`,
  `TestParseEventRejectsInvalidJSON`, `TestParseEventEmptyAndUnknownFields`); known event types
  `b2:ObjectCreated:Upload`, `b2:ObjectDeleted:Delete`, `b2:HideMarkerCreated:Hide` and future types
  tolerated (`TestParseEventKnownAndFutureEventTypes`); no timestamp freshness window and at-least-once
  delivery, dedupe on `eventId` (`b2/webhook.go` doc, `CHANGELOG.md` 0.10.0).
- Corrected: the event field list now follows blazer's struct (adds `eventVersion` and `matchedRuleName`,
  uses `eventTimestamp` as integer milliseconds, wraps events in `{ "events": [...] }`); `parse_events` does
  not return `EmptySecret` because it takes no secret; absent per-event fields no longer imply a parse
  error.
- Rust-specific API choices include `verify_and_parse`, `WebhookError`, the event-type enum and
  the redacting secret type. Local vectors cover verification, unknown events and redaction.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Verify before parse, over raw bytes | R1, R3, R6 |
| Constant-time, strict header, empty secret | R1, R2, R4 |
| 1 MiB cap | R5 |
| Caller dedupes eventId | scope boundary, R10 docs |
| Secret redacted, no heavy deps | R8, R9, Design |

## Open questions from the intent

- Framework adapters: resolved, none; core functions only. (R10)
- Schema forward compatibility: resolved, tolerate unknown fields and event types and absent per-event
  fields, matching blazer. (R7)
- Event field list: resolved, blazer's eleven fields. (R7)
- `verify_and_parse`: a convenience API exercised by local signature and event vectors in live mode. (R6)

## Areas of concern

1. Signature verification is a security boundary: a non-constant-time compare or parse-before-verify would
   allow forgery. Owner: Applied AI / security reviewer. Covered by R1, R6.
2. Replays and duplicate deliveries pass verification; applications that skip deduplication will double
   process. The docs call this out. Owner: Applied AI. Covered by R10 docs.
3. A signature mismatch reason must not leak which check failed (an oracle). Owner: Applied AI / security
   reviewer. Covered by R2, R3 (one `InvalidSignature` variant).


The [B2 Event Notifications reference](https://www.backblaze.com/docs/cloud-storage-event-notifications-reference-guide)
states that delete events carry a non-null object size and hide markers have size zero. The SDK
still tolerates absent per-event fields for partial or future payloads; applications must use
`eventType`, not absence of size, to distinguish event kinds.
