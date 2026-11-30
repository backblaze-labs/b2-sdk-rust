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
Typed `FileLockEnabled` and `DefaultRetention` (mode plus period) accepted by `BucketCreate` and `BucketUpdate` and parsed on list/get, with the SDK sending default retention on create so callers need not make a second call.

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
- Setting these needs `writeBucketRetentions`; reading needs `readBucketRetentions`.

## Open questions
- Whether to also send default retention on create (the Go SDK does not). Recommended: yes, since the v4 API accepts it, noted as a deliberate divergence in the spec.
