---
type: Intent
title: "Bucket replication configuration (direct)"
description: "Read, create and update a bucket's replication configuration directly through bucket create and update."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Bucket replication configuration (direct)
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
B2 replication copies new files from a source bucket to a destination bucket, and the configuration lives on the bucket as `replicationConfiguration`, with an `asReplicationSource` side (rules and the source key) and an `asReplicationDestination` side (a source-to-destination key mapping). Callers who manage this themselves need typed access. The Go SDK exposes `BucketAttrs.ReplicationConfig`; on update nil leaves it unchanged, an empty configuration is rejected, and a partial update needs a readable existing role to preserve the other side safely.

## Proposed outcome
A typed `ReplicationConfiguration` accepted by `BucketCreate` and `BucketUpdate` and parsed on list/get, with the Go SDK's semantics: unset keeps, empty is rejected locally, and a partial update fails clearly if the existing configuration cannot be read.

## Affected users and APIs
- Rust applications and tools that provision or inspect B2 buckets.
- `Client::buckets()` and the wire types in `core-types`.
- `replicationConfiguration` on `b2_create_bucket` and `b2_update_bucket`; the same field in `b2_list_buckets` responses.
- Callers that need the merge-safe higher-level route should use `bucket-replication-helper`.
- Depends on `bucket-crud`.

## Constraints
- Unit-testable offline through the injected `HttpTransport` mock; no live account needed for the default suite.
- Async-only (tokio); every public future is `Send`. Reuses the `Client` session, retries and error type from `foundation/transport-auth` and `foundation/errors-retries`.
- Rule fields follow v4: `replicationRuleName`, `destinationBucketId`, `fileNamePrefix`, `includeExistingFiles`, `isEnabled`, `priority`; `sourceApplicationKeyId` and `sourceToDestinationKeyMapping` for the keys.
- Reading the existing configuration needs `listBuckets` and `readBucketReplications`; writing needs `writeBuckets` and `writeBucketReplications`.
- Not available through the Terraform provider; this SDK is the programmatic path.

## Open questions
- How a partial update (source side only) preserves the destination side. Recommended: read the current configuration, merge the untouched side, and fail with a typed error if the read is not permitted; resolved in the spec.
