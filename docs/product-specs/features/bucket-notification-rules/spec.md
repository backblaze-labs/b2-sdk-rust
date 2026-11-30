---
type: Spec
title: "Bucket event notification rules"
description: "Numbered requirements and design for reading and replacing bucket notification rules."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-notification-rules/intent.md
---

# Spec: Bucket event notification rules
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `bucket.notification_rules`.

## What it does
Reads the current rule set (`b2_get_bucket_notification_rules`) and replaces it (`b2_set_bucket_notification_rules`). A `NotificationRule` carries a name, event types, an enabled flag, an object-name prefix, a target configuration (webhook URL, optional custom headers, an HMAC signing secret) and a maximum events per batch. An `update_rules` helper serializes read-modify-write per bucket within one process.

## What it does not do
No webhook delivery, retry or dead-lettering (that is the service and the receiver). No signature verification or event parsing (`bucket-inbound-webhook`). No setting of suspension state. No cross-process or cross-machine locking. No other target types beyond what the v4 API defines; unknown target types parse into a catch-all variant.

## Limits & caveats
Replace-all means two callers racing from a stale read can drop each other's rules; the in-process lock fixes this for one process only, and cross-process safety is the caller's. A rule the service has suspended stays suspended until the caller re-enables it by sending the rule with `isEnabled` as desired, and the SDK does not hide that state. Reads return the signing secret as the service does, so the type redacts it in `Debug`. The simulator does not implement these endpoints, so live or mock tests are required (see `client-simulator`).

Sources: Core SDKs page §9 (defaults); the Blazer usage guide ("Work with buckets" and the matching
reference rows); the B2 Native API v4 bucket endpoints. Where the usage guide and the Core SDKs page
disagree, the Core SDKs page wins.

## Requirements

- **R1.** `notification_rules(bucket_id)` MUST call `b2_get_bucket_notification_rules` with the bucket ID and parse `eventNotificationRules` into `Vec<NotificationRule>` including `isSuspended` and `suspensionReason` — Verify: unit test against a verbatim v4 fixture with an enabled and a suspended rule.
- **R2.** `set_notification_rules(bucket_id, rules)` MUST call `b2_set_bucket_notification_rules` with the full list as `eventNotificationRules` and return the stored rules — Verify: unit test asserts the request body equals the input list.
- **R3.** `set_notification_rules` with an empty `Vec` MUST send an empty list to clear all rules, and the docs MUST state that it is destructive — Verify: test asserts the body contains `"eventNotificationRules":[]`.
- **R4.** `NotificationRule` MUST serialize `name`, `eventTypes`, `isEnabled`, `objectNamePrefix`, `maxEventsPerBatch` and `targetConfiguration` (`targetType`, `url`, `customHeaders`, `hmacSha256SigningSecret`), and the SDK MUST NOT serialize `isSuspended` or `suspensionReason` — Verify: serde test asserts the outgoing JSON lacks both suspension keys.
- **R5.** Rule names MUST be unique in a submitted list; duplicates and an empty name MUST fail locally with `InvalidConfig` — Verify: table test asserts `InvalidConfig` and zero transport calls.
- **R6.** The signing secret and custom header values MUST be wrapped in a redacting type excluded from `Debug`, `Display` and error text — Verify: canary test seeds a secret marker, formats the rule and every error variant, and asserts a count of 0.
- **R7.** `update_rules(bucket_id, f)` MUST serialize concurrent calls for the same bucket ID in one process so that the second call's read observes the first call's write — Verify: barrier test with two concurrent appends asserts both rules are present in the final set.
- **R8.** `update_rules` for two different bucket IDs MUST NOT block each other — Verify: test asserts both complete while one closure is held open.
- **R9.** An unknown `targetType` or event type MUST parse into a catch-all variant without failing the whole read — Verify: parse test with an unrecognized target type.

## Design

`src/buckets/notifications.rs` defines `NotificationRule`, `NotificationTarget` (an extensible enum with a `Webhook` variant and a catch-all), `WebhookTarget`, `CustomHeader` and a `Secret` wrapper shared with the transport-auth redaction type. The two calls are `async fn`s on `BucketsClient` using the shared executor. `update_rules` takes a `tokio::sync::Mutex` from a map keyed by bucket ID held in `ClientInner`, reads, applies the caller's closure to the `Vec`, and writes, holding the per-bucket guard across the awaits (intentional and documented). The map entry is removed when unused to bound memory.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Offline unit-testable | R1-R9 via the mock transport |
| Async, shared session | `bucket-crud` executor path |
| Replace-all contract | R2, R3 |
| Secrets never logged | R6 |
| Suspension service-managed | R4 |

## Open questions from the intent

- Lock scope: resolved, per bucket ID. (R7, R8)
- `upsert_rule`: resolved, offered as a closure-based `update_rules` instead. (R7)

## Areas of concern

1. Replace-all with a stale read silently deletes other rules; the in-process lock is only a partial mitigation. Owner: Applied AI; limits stated in the docs and covered by R7.
2. Holding an async mutex across network awaits can stall callers if the service hangs; the caller's deadline bounds it. Owner: Applied AI.
3. The signing secret appears in responses and in memory; redaction must hold for every formatter. Owner: Applied AI / security reviewer; covered by R6.
