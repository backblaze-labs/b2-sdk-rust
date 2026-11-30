---
type: Intent
title: "Bucket default Object Lock"
description: "Enable Object Lock on a bucket and set its default retention through bucket create and update."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Bucket default Object Lock
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Object Lock makes file versions immutable for a retention period. A bucket can enable Object Lock and carry a default retention (a mode and a period) applied to new files. Callers need to set this at creation and update it later. The Go SDK has `FileLockEnabled` and `DefaultRetention` on `BucketAttrs`, and notably forwards file-lock at create but not `DefaultRetention` in v0.10.1, so default retention is set by a following update.

## Proposed outcome
Typed `FileLockEnabled` and `DefaultRetention` (mode plus period) accepted by `BucketCreate` and `BucketUpdate` and parsed on list/get, with default retention configured through an update after creation, as in blazer. `create` sends `fileLockEnabled` but never `defaultRetention`.

## Affected users and APIs
- Rust applications and tools that provision or inspect B2 buckets.
- `Client::buckets()` and the wire types in `core-types`.
- `fileLockEnabled` and `defaultRetention` on `b2_create_bucket` and `b2_update_bucket`; `fileLockConfiguration` in `b2_list_buckets` responses.
- Per-file retention and legal hold are separate: `lock-per-file-retention`, `lock-legal-hold`, `lock-bypass-governance`.
- Depends on `bucket-crud`.

## Constraints
- Unit-testable offline through the injected `HttpTransport` mock; no live account needed for the default suite.
- Async-only (tokio); every public future is `Send`. Reuses the `Client` session, retries and error type from `foundation/transport-auth` and `foundation/errors-retries`.
- Retention mode is `governance` or `compliance`; the period is a number of days or years. Enabling Object Lock on a bucket is a one-way change on the service, so the SDK documents it and never turns it off.
- Setting these needs `writeBucketRetentions` (blazer `b2/b2.go:326,337`, `b2/baseline.go:473,498`); reading needs `readBucketRetentions` (recommendation, blazer silent: the string does not occur in blazer, which only documents a hidden value as `isClientAuthorizedToRead: false`, `internal/b2types/b2types.go:132-148`).

## Open questions
All resolved; decisions are normative in `spec.md`.
- Whether to send default retention on create: resolved, no. Blazer v0.10.1 forwards CORS, file-lock, default encryption and replication at create but not `DefaultRetention` (Go guide "Work with buckets"; `b2/b2.go:571` passes no retention to `createBucket`); `DefaultRetention` needs a follow-up update (`b2/b2.go:546-547,581-590`; main performs that update inside `NewBucket` and deletes the new bucket if it fails). The Rust `BucketCreate` has no default-retention field; callers create with `file_lock_enabled(true)` and then call `update`. Spec R2.
- The clear form of default retention: resolved as a recommendation (blazer silent: its `Retention` type omits an empty mode, `internal/b2types/b2types.go:561-565`, so blazer cannot send a clear). The SDK sends `{"mode":null}`; to be confirmed by the live test before release. Spec R3.
