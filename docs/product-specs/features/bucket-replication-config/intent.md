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
- Rule fields follow v4 (blazer `internal/b2types/b2types.go:597-613`): `replicationRuleName`, `destinationBucketId`, `fileNamePrefix`, `includeExistingFiles`, `isEnabled`, `priority`; `sourceApplicationKeyId` and `sourceToDestinationKeyMapping` for the keys.
- Reading the existing configuration needs `listBuckets` and `readBucketReplications`; writing needs `writeBuckets` and `writeBucketReplications` (blazer `b2/replication.go:92,120-122`, `b2/b2.go:349-351`). B2 also requires a verified email and payment history before a first replication configuration (`b2/b2.go:352`).
- Not available through the Terraform provider; this SDK is the programmatic path.

## Open questions
All resolved; decisions are normative in `spec.md`.
- How a partial update (source side only, or destination side only) preserves the other side: resolved. As in blazer (`b2/baseline.go:336-368`), the unsupplied role is carried over from the bucket's last-read configuration; supplying both roles replaces both with no merge; `None` on update leaves replication untouched even if unreadable. The Rust update re-reads the bucket via `get` first (recommendation, blazer silent, unverified live: blazer merges from the handle's cached state) and fails with a typed `ReplicationUnreadable` error, sending nothing, if the read comes back with `isClientAuthorizedToRead: false` (blazer `b2/baseline.go:433-436`, `docs/b2-contracts.md:61-63`). Spec R6, R7.
