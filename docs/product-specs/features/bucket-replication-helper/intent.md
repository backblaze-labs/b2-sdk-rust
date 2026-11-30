---
type: Intent
title: "Bucket replication helper (merge rule and key mapping)"
description: "Add a source replication rule and a destination key mapping across two buckets without discarding existing settings."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Bucket replication helper (merge rule and key mapping)
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Setting replication up by hand means editing two buckets in the right order and preserving every rule and mapping already there. A caller who sends a fresh configuration discards existing rules. The Go SDK's `SetupReplication` merges one source rule and one destination key mapping into the existing configurations, and `ReplicationStatus` lists the configured rules including disabled ones.

## Proposed outcome
A `setup_replication` function that, given a source bucket, a destination bucket and caller-provisioned key IDs, merges a rule and a mapping into the current state and applies the two updates, plus `replication_status` that returns the configured rules.

## Affected users and APIs
- Rust applications and tools that provision or inspect B2 buckets.
- `Client::buckets()` and the wire types in `core-types`.
- `b2_list_buckets` and `b2_update_bucket` on two buckets, possibly from two accounts' clients.
- Callers who need full control should use `bucket-replication-config`.
- Depends on `bucket-crud` and `bucket-replication-config`.

## Constraints
- Unit-testable offline through the injected `HttpTransport` mock; no live account needed for the default suite.
- Async-only (tokio); every public future is `Send`. Reuses the `Client` session, retries and error type from `foundation/transport-auth` and `foundation/errors-retries`.
- The helper does not create keys or check their capabilities. The source key needs `readFiles`, `readFileLegalHolds`, `readFileRetentions`; the destination key needs `writeFiles`, `writeFileLegalHolds`, `writeFileRetentions`, `deleteFiles`. Clients reading configuration need `listBuckets` and `readBucketReplications`; clients updating need `writeBuckets` and `writeBucketReplications`.
- Rule options follow the Go helper: rule name, priority, file name prefix, include-existing-files.

## Open questions
- Failure handling between the two non-atomic updates. Recommended: update the destination first, and on a source failure return an error that states the destination was already changed, without auto-rollback; resolved in the spec.
