---
type: Intent
title: "Inbound notification webhook verification"
description: "Verify and parse incoming B2 event-notification webhooks: signature check over the raw body and typed events."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Inbound notification webhook verification
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
When bucket notification rules deliver events, B2 posts a JSON body to the application's HTTPS endpoint and
signs it in the `X-Bz-Event-Notification-Signature` header (`v1=` plus a 64-character hex HMAC-SHA256 over
the raw body, keyed with the rule's signing secret). An application that parses before verifying, or that
re-serializes the JSON, either accepts forged events or rejects genuine ones. The Go SDK ships
`VerifySignature` and `ParseEvent` with a 1 MiB cap (`MaxWebhookBodySize`, blazer `b2/webhook.go`); the Rust SDK needs the same, framework-agnostic.

## Proposed outcome
`verify_signature(body, header, secret)` and `parse_events(body)` helpers, plus `verify_and_parse`, that
check the signature in constant time over the exact raw bytes, cap the body at 1 MiB, and return typed
events. They are plain functions over bytes, with no web-framework dependency.

## Affected users and APIs
- Callers running an HTTPS endpoint that receives B2 event notifications.
- The `X-Bz-Event-Notification-Signature` header and the event JSON body, an object
  `{ "events": [ { "accountId", "bucketId", "bucketName", "eventId", "eventTimestamp", "eventType",
  "eventVersion", "matchedRuleName", "objectName", "objectSize"?, "objectVersionId"? } ] }`.
- The rule signing secret (set through `bucket-notification-rules`).

## Constraints
- Verify before parsing, over the unmodified raw bytes.
- Constant-time digest comparison; reject missing, malformed, mismatched signatures and an empty secret. The
  secret is used verbatim as the HMAC key bytes (no decoding).
- Bodies larger than 1 MiB are rejected before any allocation or hashing beyond the cap.
- Delivery is at-least-once: the application must dedupe on `eventId`; the SDK does not.
- The secret is redacted in `Debug` and errors. Async-friendly (pure, `Send + Sync`), no new heavy deps.

## Open questions
All resolved; each is restated as a decision in the spec.
- Whether to ship an axum or hyper adapter. Resolved: no, the core functions only (blazer ships none).
- Event schema forward compatibility. Resolved: `#[non_exhaustive]` structs that tolerate unknown fields and
  event types, and tolerate absent per-event fields exactly as blazer does (`b2/webhook.go`, a batch event may
  carry only `eventId`, `eventType` and `objectSize`); only a missing, null or non-array `events` is an error.
- Event field list. Resolved: corrected to blazer's `Event` struct (above); the earlier guessed names
  `event_id`/`object_version_id`/`account_id` kept as Rust spellings, with `event_version` and
  `matched_rule_name` added.
- Whether `verify_and_parse` exists. Resolved: yes, a Rust convenience (blazer exposes only `VerifySignature`
  and `ParseEvent`); it verifies first. Local vectors in the [live-mode demo](../../live-verification.md#client-behavior-and-inbound-webhooks) exercised this ordering.
