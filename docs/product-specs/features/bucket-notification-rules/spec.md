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

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: rule CRUD, returned configuration and update readback. Empty and
duplicate names were rejected locally in the live-mode run, which also checked suspension-field
serialization locally. Lock scope, concurrent updates and webhook delivery remain unverified live.
[Demo evidence](../../live-verification.md#object-lock-and-notifications).

## What it does
Reads the current rule set (`b2_get_bucket_notification_rules`, GET with a `bucketId` query) and replaces it (`b2_set_bucket_notification_rules`, POST). A `NotificationRule` carries a name, event types, an enabled flag, an object-name prefix and a target configuration (`targetType`, webhook URL, optional custom headers, an HMAC signing secret and a maximum events per batch, all inside `targetConfiguration`). An `update_rules` helper serializes read-modify-write per bucket within one process.

## What it does not do
No webhook delivery, retry or dead-lettering (that is the service and the receiver). No signature verification or event parsing (`bucket-inbound-webhook`). No setting of suspension state. No cross-process or cross-machine locking. No other target types beyond what the v4 API defines; unknown target types parse into a catch-all variant.

## Limits & caveats
Replace-all means two callers racing from a stale read can drop each other's rules; the in-process lock fixes this for one process only, and cross-process safety is the caller's. A rule the service has suspended can only be deleted, not edited: the SDK reads and exposes the suspended state and the caller removes the rule from the replacement list (blazer `b2/notification.go:52-55,69-73`). Reads can carry the signing secret as the service returns it (blazer `b2/notification_rules_wire_test.go:170-172`), so the type redacts it in `Debug`. The simulator stores and validates rules without delivering webhooks (see `client-simulator`); live delivery still requires separate testing.

Sources: Core SDKs page §9 (defaults); the Blazer usage guide ("Work with buckets" and the matching
reference rows); the B2 Native API v4 bucket endpoints. Where the usage guide and the Core SDKs page
disagree, the Core SDKs page wins. Wire shapes and behavior were verified against blazer
(`internal/b2types/b2types.go`, `base/base.go`, `b2/notification.go`, `b2/notification_rules_wire_test.go`;
path:line cited per requirement); Rust-specific choices are verified as described by each requirement.

## Requirements

- **R1.** `notification_rules(bucket_id)` MUST send `b2_get_bucket_notification_rules` as an HTTP GET with the bucket ID as the `bucketId` query parameter (blazer `base/base.go:1199-1212`) and parse `eventNotificationRules` into `Vec<NotificationRule>` including `isSuspended` and `suspensionReason` (`internal/b2types/b2types.go:212-235`) — Verify: unit test against a verbatim v4 fixture with an enabled and a suspended rule, asserting the method is GET and the query is `bucketId=<id>`.
- **R2.** `set_notification_rules(bucket_id, rules)` MUST POST `b2_set_bucket_notification_rules` with `bucketId` and the full list as `eventNotificationRules` (blazer `b2types.go:218-221`, `base/base.go:1219-1234`) and return the stored rules parsed from the response, which has the same shape as the get response (`b2types.go:223`). The live demo verified the stored result and independent readback — Verify: unit test asserts the request body equals the input list and the returned rules equal the response.
- **R3.** `set_notification_rules` with an empty `Vec` MUST send an empty JSON array (never `null`, which B2 does not treat as an empty set) to clear all rules, and the docs MUST state that it is destructive (blazer `base/base.go:1214-1224`) — Verify: test asserts the body contains `"eventNotificationRules":[]`.
- **R4.** `NotificationRule` MUST serialize `name`, `eventTypes`, `isEnabled`, `objectNamePrefix` and `targetConfiguration` always, with `targetConfiguration` holding `targetType`, `url`, `customHeaders` (`[{"name","value"}]`), `hmacSha256SigningSecret` and `maxEventsPerBatch`; the last three are omitted when unset (no secret means no field). `maxEventsPerBatch` lives inside `targetConfiguration`, not on the rule (blazer `b2types.go:228-236,246-286`, `b2/notification_test.go:203-214`, `b2/notification_rules_wire_test.go:160-162`). The SDK MUST NOT serialize `isSuspended` or `suspensionReason`: verified by a local serialization check in the live-mode demo — Verify: serde test asserts the outgoing JSON has no suspension keys, `maxEventsPerBatch` only under `targetConfiguration`, and no `hmacSha256SigningSecret` for a rule without a secret.
- **R5.** Rule names MUST be unique in a submitted list; duplicates and an empty name MUST fail locally with `InvalidConfig`. The live-mode demo observed both local errors. No-request proof remains offline — Verify: table test asserts `InvalidConfig` and zero transport calls.
- **R6.** The signing secret and custom header values MUST be wrapped in a redacting type excluded from `Debug`, `Display` and error text, mirroring blazer, which redacts `WebhookNotificationTarget` and `NotificationCustomHeader` in every formatter (`b2/credential_format.go:48-63`) — Verify: canary test seeds a secret marker, formats the rule and every error variant, and asserts a count of 0.
- **R7.** (recommendation, blazer silent, unverified live) `update_rules(bucket_id, f)` MUST serialize concurrent calls for the same bucket ID in one process so that the second call's read observes the first call's write — Verify: barrier test with two concurrent appends asserts both rules are present in the final set.
- **R8.** (recommendation, blazer silent, unverified live) `update_rules` for two different bucket IDs MUST NOT block each other — Verify: test asserts both complete while one closure is held open.
- **R9.** An unknown `targetType` or event type MUST parse into a catch-all variant without failing the whole read; blazer decodes webhook fields only for `targetType == "webhook"` and keeps other types as the bare type string (`b2types.go:281-299`), and carries event types as plain strings such as `b2:ObjectCreated:Upload` (`b2/notification_rules_wire_test.go:232`) — Verify: parse test with an unrecognized target type and event type.

## Design

`src/buckets/notifications.rs` defines `NotificationRule`, `NotificationTarget` (an extensible enum with a `Webhook` variant and a catch-all), `WebhookTarget`, `CustomHeader` and a `Secret` wrapper shared with the transport-auth redaction type. The two calls are `async fn`s on `BucketsClient` using the shared API retry and 401-refresh executor, including an authorized GET path. `update_rules` holds a process-wide per-bucket async lock across its read and write and applies a synchronous fallible closure; the callback error aborts without writing and is returned separately from SDK errors. The registry safely evicts a lock only when no waiter or holder can still reference it. Independently constructed clients in the same process share the registry; other processes are not coordinated.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Offline unit-testable | R1-R9 via the mock transport |
| Async, shared session | `bucket-crud` executor path |
| Replace-all contract | R2, R3 |
| Secrets never logged | R6 |
| Suspension service-managed | R4 |

## Open questions from the intent

- Lock scope: decided, per bucket ID; the lock itself is a recommendation (blazer silent, unverified live). (R7, R8)
- `upsert_rule`: decided, not offered separately; the closure-based `update_rules` covers it. The live demo verified a prefix change via this helper. (R7)

## Areas of concern

1. Replace-all with a stale read silently deletes other rules; the in-process lock is only a partial mitigation. Owner: Applied AI; limits stated in the docs and covered by R7.
2. Holding an async mutex across network awaits can stall callers if the service hangs; the caller's deadline bounds it. Owner: Applied AI.
3. The signing secret appears in responses and in memory; redaction must hold for every formatter. Owner: Applied AI / security reviewer; covered by R6.
