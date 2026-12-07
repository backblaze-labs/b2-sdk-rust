---
type: Spec
title: "Application keys scoped to multiple buckets"
description: "Numbered requirements and design for the v4 multi-bucket key schema, the single-bucket downgrade and empty-ID rejection."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/keys-multi-bucket/intent.md
---

# Spec: Application keys scoped to multiple buckets
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `keys.multi_bucket`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: create/list preserved both bucket IDs and the prefix. Duplicate IDs
were rejected locally during the live-mode run. Exact endpoint and request-shape assertions remain
offline.
[Demo evidence](../../live-verification.md#bucket-settings-and-keys).

## What it does
Adds a bucket scope to key creation. With two or more bucket IDs it sends the v4 `bucketIds` array to `/b2api/v4/b2_create_key`; with
exactly one ID it sends the legacy single `bucketId` (v3 shape) to `/b2api/v3/b2_create_key`; with an explicitly empty set or any empty
ID it fails locally. With no scope supplied the key is account-wide.

## What it does not do
No create/list/delete mechanics (that is `keys-crud`); no validation that a bucket ID exists or belongs to
the account (the server decides); no capability preflight; no bucket-scoped `Bucket::create_key` that
accepts a bucket list (a bucket handle implies exactly its own ID).

## Limits & caveats
`None` (no scope) and `Some(vec![])` are different inputs: the first is intentional account-wide access,
the second is rejected. One ID is sent as `bucketId` on the v3 endpoint, not a one-element `bucketIds`, because a key minted by
v4 is unusable by v3-only clients while a v3 single-bucket key works on both (blazer `Client.CreateKey`
comment). A multi-bucket key is usable only against B2 native API v4. A `namePrefix` requires a non-empty
scope (`keys-crud` R11). Duplicate rejection is a recommendation: blazer forwards duplicates unchanged. Listed keys report `bucketIds`; a key scoped to a bucket that was later
deleted can list a stale ID. Capabilities that are not bucket-scoped (for example `listBuckets`) still
apply per B2's rules. Mirrors Go `b2.BucketIDs` (`ErrInvalidBucketIDs`, `b2/key.go`), `base.CreateKey` (v3) and
`base.CreateKeyMultiBucket` (v4); blazer rejects `BucketIDs` on `(*Bucket).CreateKey` (`ErrBucketIDsOnBucket`),
which the Rust API satisfies by not offering a list there.

## Requirements

- **R1.** A scope of two or more non-empty IDs MUST send `bucketIds` as a JSON array to
  `/b2api/v4/b2_create_key` and MUST NOT send `bucketId`. — Verify: `multi_ids_send_bucket_ids_array` asserts the request body.
- **R2.** A scope of exactly one ID MUST send the legacy `bucketId` string to `/b2api/v3/b2_create_key` and
  MUST NOT send `bucketIds`.
  — Verify: `single_id_downgrades_to_bucket_id`.
- **R3.** An explicitly empty scope (`Some(vec![])`) MUST fail with a validation error and send no request.
  — Verify: `empty_scope_rejected_sends_nothing` (mock records zero requests).
- **R4.** Any empty-string ID inside the scope MUST fail with a validation error and send no request.
  — Verify: `empty_id_rejected_sends_nothing` for `["a", ""]` and `[""]`.
- **R5.** An absent scope (`None`) MUST send neither `bucketId` nor `bucketIds` (to `/b2api/v3/`, as blazer
  does), producing an account-wide key. — Verify: `no_scope_is_account_wide`.
- **R6.** Duplicate IDs MUST be rejected as a validation error rather than silently deduplicated
  (local validation, exercised in the live-mode demo). —
  Verify: `duplicate_ids_rejected`.
- **R7.** A created or listed key MUST expose its scope as a list of bucket IDs regardless of which wire
  shape (`bucketId` or `bucketIds`) the response used; a non-empty `bucketIds` wins, else a non-empty
  `bucketId` becomes a one-element list, else empty (blazer `keyBucketIDs`). — Verify: `scope_parses_both_wire_shapes` with
  verbatim v4 and legacy fixtures.
- **R8.** IDs MUST be typed as `BucketId` newtypes from `core-types`; a plain string MUST NOT type-check
  where a `BucketId` is required. — Verify: a `trybuild` compile-fail test.

## Design

The scope is part of `CreateKeyOptions` from `keys-crud` as `bucket_ids: Option<Vec<BucketId>>`.
Validation runs in the options builder before any transport call: reject `Some` with an empty vector, an
empty ID or a duplicate. The request encoder then maps the validated scope onto the wire and the endpoint
version: `None` omits both fields (v3), one ID emits `bucketId` (v3), several emit `bucketIds` (v4). Response key types deserialize both
`bucketId` and `bucketIds` into one `Vec<BucketId>` through a custom deserializer. Nothing new is added to
the transport; the encoding is a pure function that is unit-tested directly.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Empty scope never becomes account-wide | R3, R4, R5 |
| Scope reflected on the returned key | R7 |
| Deleted-bucket handling stays in auth | out of scope here; see `foundation/transport-auth` R1 (blazer `b2types.AllowedBucket`: name empty only for a deleted bucket) |
| Offline unit-testable | R1-R7 via the `HttpTransport` mock |

## Open questions from the intent

- Duplicates: resolved — rejected, so a caller bug is visible; verified locally in live mode. (R6)

## Areas of concern

1. Silently widening access is a security failure; `None` versus `Some(vec![])` must stay distinct through
   every refactor. Owner: Applied AI / security reviewer. Covered by R3 and R5.
2. The single-ID downgrade must not drift from the wire form servers expect. Owner: Applied AI. Covered by
   R1 and R2.
