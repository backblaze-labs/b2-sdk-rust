---
type: Intent
title: "Bucket create, list, update and delete"
description: "Create, list, update and delete buckets with b2_create_bucket, b2_list_buckets, b2_update_bucket and b2_delete_bucket."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Bucket create, list, update and delete
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Every feature that touches objects starts from a bucket. Callers need to create a bucket, find it by name or ID, list the buckets their key can see, change its settings and delete it. The Go SDK exposes `Client.Bucket`, `NewBucket`, `ListBuckets`, `Bucket.Update` and `Bucket.Delete`. Two behaviours are easy to get wrong: `NewBucket` returns an existing same-name bucket without reapplying the supplied attributes, and `Update` sends only the fields the caller supplied, where a nil map or slice keeps the stored value and an empty non-nil one clears it.

## Proposed outcome
A `BucketsClient` reached through `Client::buckets()` with `create`, `get` (by name), `list`, `update` and `delete`, plus a `Bucket` handle that carries the bucket ID and name. Update is a partial-field request built from a `BucketUpdate` where every setting is optional, so a caller changes one setting without resending or clobbering the others.

## Affected users and APIs
- Rust applications and tools that provision or inspect B2 buckets.
- `Client::buckets()` and the wire types in `core-types`.
- `b2_create_bucket`, `b2_list_buckets`, `b2_update_bucket`, `b2_delete_bucket`.
- Sibling capabilities that set one setting through create/update: `bucket-cors`, `bucket-lifecycle`, `bucket-replication-config`, `bucket-default-lock`.

## Constraints
- Unit-testable offline through the injected `HttpTransport` mock; no live account needed for the default suite.
- Async-only (tokio); every public future is `Send`. Reuses the `Client` session, retries and error type from `foundation/transport-auth` and `foundation/errors-retries`.
- On update, `None` keeps the stored value and an explicit empty collection clears it, mirroring the Go SDK; this is not true of every field, so each field's rule is stated in its spec.
- Bucket names are 6 to 50 characters from letters, digits and hyphens, and cannot start with `b2-`; the service enforces this and the SDK surfaces its error rather than duplicating the rule.
- A key restricted to one bucket sees only that bucket from `list`; this is service behaviour, not SDK filtering.

## Open questions
- Whether `get` by name is a `list` with a name filter or a client-side scan. Recommended: `b2_list_buckets` with `bucketName`, resolved in the spec.
- Whether `ifRevisionIs` is exposed on update in the first version. Recommended: yes, as an optional field.
