---
type: Intent
title: "Bucket event notification rules"
description: "Get and replace a bucket's webhook event notification rules with b2_get_bucket_notification_rules and b2_set_bucket_notification_rules."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Bucket event notification rules
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
B2 can post an event to a webhook when files are created or removed. The rules live on the bucket and are read and written as a whole. Callers need typed rules and a safe read-modify-write path, because setting rules replaces the entire set and a nil or empty list clears it. The Go SDK exposes `Bucket.NotificationRules` and `Bucket.SetNotificationRules`, and its guide shows reading first and refusing to silently replace a same-name rule.

## Proposed outcome
`BucketsClient::notification_rules(bucket_id)` and `set_notification_rules(bucket_id, rules)` with typed `NotificationRule` values, a documented replace-all contract, and a serialized read-modify-write helper so concurrent updates in one process do not lose rules.

## Affected users and APIs
- Rust applications and tools that provision or inspect B2 buckets.
- `Client::buckets()` and the wire types in `core-types`.
- `b2_get_bucket_notification_rules` (an HTTP GET with a `bucketId` query parameter, blazer `base/base.go:1199-1212`) and `b2_set_bucket_notification_rules` (a POST with `bucketId` and `eventNotificationRules`, `base/base.go:1214-1234`). The [live rule CRUD checks](../../live-verification.md#object-lock-and-notifications) used a key with `readBucketNotifications` and `writeBucketNotifications`. The missing-capability cases were outside that run.
- Receivers of the events use `bucket-inbound-webhook` to verify and parse them.
- Depends on `bucket-crud` for the bucket handle.

## Constraints
- Unit-testable offline through the injected `HttpTransport` mock; no live account needed for the default suite.
- Async-only (tokio); every public future is `Send`. Reuses the `Client` session, retries and error type from `foundation/transport-auth` and `foundation/errors-retries`.
- Setting rules is replace-all: the submitted list becomes the full set, and an empty list clears it.
- A rule's signing secret and custom header values are secrets: never logged, never `Debug`-printed, never in errors.
- Suspension (`isSuspended`, `suspensionReason`) is managed by the service; the SDK reads it and never sends it, and a suspended rule can only be deleted, not edited (blazer `b2/notification.go:52-55,69-73`).

## Open questions
All resolved; decisions are normative in `spec.md`.
- Whether the in-process update lock is per `Client` or per bucket ID: resolved, per bucket ID. The in-process lock is a Rust addition; recommendation (unverified live, blazer silent: blazer's `SetNotificationRules` is a plain replace and the guide shows an unlocked read-modify-write). Spec R7, R8.
- Whether a helper `upsert_rule` is offered: resolved, no separate `upsert_rule`; the closure-based `update_rules` covers it as a thin read-modify-write over the two calls. The [live demo](../../live-verification.md#object-lock-and-notifications) verified a prefix change via the helper. Spec R7.
