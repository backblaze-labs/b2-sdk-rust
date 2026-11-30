---
type: Intent
title: "Bucket lifecycle rules"
description: "Set and clear lifecycle rules that hide and delete old file versions, through bucket create and update."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Bucket lifecycle rules
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
B2 keeps every version of a file until a rule removes it, so storage cost grows without lifecycle rules. Callers need to express 'hide after N days, delete N days after hiding, cancel stale large uploads after N days' per name prefix. The Go SDK has `LifecycleRule` in `BucketAttrs`; on update a nil slice keeps the rules and an empty non-nil slice clears them.

## Proposed outcome
A typed `LifecycleRule` accepted by `BucketCreate` and `BucketUpdate` and parsed back on list/get, with `None` keeping and an empty list clearing the stored rules.

## Affected users and APIs
- Rust applications and tools that provision or inspect B2 buckets.
- `Client::buckets()` and the wire types in `core-types`.
- `lifecycleRules` on `b2_create_bucket` and `b2_update_bucket`; the same field in `b2_list_buckets` responses.
- Depends on `bucket-crud` for the request envelope.

## Constraints
- Unit-testable offline through the injected `HttpTransport` mock; no live account needed for the default suite.
- Async-only (tokio); every public future is `Send`. Reuses the `Client` session, retries and error type from `foundation/transport-auth` and `foundation/errors-retries`.
- Fields follow v4 as blazer serializes them (`internal/b2types/b2types.go:80-84`; unset day counts are omitted, not sent as `null`): `fileNamePrefix`, `daysFromUploadingToHiding`, `daysFromHidingToDeleting`, `daysFromStartingToCancelingUnfinishedLargeFiles`; day counts are optional per rule; responses may carry `null` for an unused count and the SDK accepts it.

## Open questions
All resolved; decisions are normative in `spec.md`.
- Append helper: resolved. None is offered; read-modify-write stays explicit, as blazer's `BucketAttrs.LifecycleRules` doc describes (`b2/b2.go:312-317`). Spec R7.
- Unknown rule fields: resolved. Blazer round-trips lifecycle fields it does not know when the list is unchanged (`b2/b2.go:312-317`, `base/base.go:1112-1126`); the Rust type keeps unknown fields on a read-then-write of an unchanged list (recommendation, blazer parity in intent). Spec R9.
