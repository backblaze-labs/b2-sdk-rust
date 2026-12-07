---
type: Intent
title: "Application keys scoped to multiple buckets"
description: "Create keys restricted to several bucket IDs using the v4 multi-bucket schema, with the legacy single-bucket form for exactly one ID."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Application keys scoped to multiple buckets
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Least-privilege access often spans a few buckets, not one and not all. The v4 `b2_create_key` accepts a
`bucketIds` list, while the legacy v3 form takes a single `bucketId`; a v4-minted key cannot authorize
against v3, so one ID stays on v3 (blazer `b2/key.go` `Client.CreateKey`, `base/base.go` `CreateKey`). Ambiguity at the edges is dangerous: an
empty list could silently mean "all buckets" and hand out an account-wide key. The Go SDK guards this with
a client-only `BucketIDs` option that rejects empty scopes and empty IDs; the Rust SDK needs the same
guard.

## Proposed outcome
Key creation accepts an explicit set of bucket IDs. Two or more IDs use the v4 multi-bucket schema; exactly
one ID uses the legacy single-bucket form; an empty set or any empty ID is rejected before a request is
sent. Omitting the scope entirely is the only way to get an account-wide key.

## Affected users and APIs
- Operators issuing least-privilege keys across several buckets.
- `b2_create_key` (`/b2api/v4/` with `bucketIds` for two or more; `/b2api/v3/` with `bucketId` for one). Base create/list/delete is `keys-crud`.

## Constraints
- An explicitly empty scope MUST NOT become an account-wide key.
- The key returned reflects the scope that was requested; listing shows the bucket IDs.
- A deleted bucket in a key's scope is reported with a null name by authorize, handled by
  `foundation/transport-auth`.
- Unit-testable offline.

## Open questions
- Whether duplicates in the ID list are rejected or deduplicated. Resolved in the spec: rejected
  (local validation, exercised in the [live-mode demo](../../live-verification.md#bucket-settings-and-keys)).
