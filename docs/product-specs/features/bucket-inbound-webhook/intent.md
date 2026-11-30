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
`VerifySignature` and an event parser with a 1 MiB cap; the Rust SDK needs the same, framework-agnostic.

## Proposed outcome
`verify_signature(body, header, secret)` and `parse_events(body)` helpers, plus `verify_and_parse`, that
check the signature in constant time over the exact raw bytes, cap the body at 1 MiB, and return typed
events. They are plain functions over bytes, with no web-framework dependency.

## Affected users and APIs
- Callers running an HTTPS endpoint that receives B2 event notifications.
- The `X-Bz-Event-Notification-Signature` header and the event JSON body.
- The rule signing secret (set through `bucket-notification-rules`).

## Constraints
- Verify before parsing, over the unmodified raw bytes.
- Constant-time digest comparison; reject missing, malformed, mismatched signatures and an empty secret.
- Bodies larger than 1 MiB are rejected before any allocation or hashing beyond the cap.
- Delivery is at-least-once: the application must dedupe on `EventID`; the SDK does not.
- The secret is redacted in `Debug` and errors. Async-friendly (pure, `Send + Sync`), no new heavy deps.

## Open questions
- Whether to ship an axum or hyper adapter. Recommended: no, the core functions only. Resolved in the spec.
- Event schema forward compatibility. Recommended: `#[non_exhaustive]` structs, tolerate unknown fields and
  event types. Resolved in the spec.
