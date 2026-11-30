---
type: Spec
title: "Bucket create, list, update and delete"
description: "Numbered requirements and design for bucket CRUD, including nil-keeps / empty-clears update semantics."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-crud/intent.md
---

# Spec: Bucket create, list, update and delete
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `bucket.crud`.

## What it does
Creates a bucket (`b2_create_bucket`), lists the buckets visible to the key with an optional name, ID or type filter (`b2_list_buckets`), looks a bucket up by name, updates a bucket (`b2_update_bucket`) sending only supplied fields, and deletes an empty bucket (`b2_delete_bucket`). `create` of an existing same-name bucket returns that bucket and does not reapply attributes, matching the Go SDK's `NewBucket`.

## What it does not do
No per-setting helpers: CORS, lifecycle, replication and default lock are specified in `bucket-cors`, `bucket-lifecycle`, `bucket-replication-config` and `bucket-default-lock`, and use this update path. No deletion of a non-empty bucket and no object purge. No notification rules (`bucket-notification-rules`). No S3 API.

## Limits & caveats
`delete` fails while the bucket holds any file version or unfinished large file; emptying it is the caller's job. Because create is idempotent on name, a caller cannot tell from the return value whether the attributes it passed were applied, so `create` also reports whether the bucket already existed. `update` is last-writer-wins unless the caller passes `ifRevisionIs`. A key limited to a bucket can read and update it only within its capabilities (`listBuckets`, `writeBuckets`).

Sources: Core SDKs page §9 (defaults); the Blazer usage guide ("Work with buckets" and the matching
reference rows); the B2 Native API v4 bucket endpoints. Where the usage guide and the Core SDKs page
disagree, the Core SDKs page wins.

## Requirements

- **R1.** `BucketsClient::create(name, BucketCreate)` MUST POST `b2_create_bucket` with `accountId`, `bucketName` and `bucketType` (`allPublic` or `allPrivate`, default private), and MUST return the created `Bucket` with `bucketId`, `revision` and the stored settings — Verify: unit test against a verbatim v4 create fixture asserts the request body fields and the parsed `bucketId`.
- **R2.** If a bucket with the same name already exists in the account, `create` MUST return it without sending a second mutating call that changes its settings, and MUST report `existed = true` — Verify: mock transport returns the service's duplicate-name error then a list hit, and the test asserts one list call, zero update calls and `existed == true`.
- **R3.** `list(filter)` MUST POST `b2_list_buckets` and parse every bucket, including `corsRules`, `lifecycleRules`, `replicationConfiguration`, `defaultRetention`, `fileLockConfiguration` and `bucketInfo`; unknown bucket types MUST map to a catch-all enum variant — Verify: unit test parses a fixture with a snapshot-type bucket and a bucket with every setting populated.
- **R4.** `get(name)` MUST resolve a bucket by name via `b2_list_buckets` with `bucketName` and MUST return a typed `NotFound` error if the list is empty — Verify: test with an empty-list fixture asserts `Error::is_not_found()`.
- **R5.** `update(bucket_id, BucketUpdate)` MUST serialize only fields set to `Some`; fields that are `None` MUST be absent from the JSON body, and the bucket ID MUST come from the handle — Verify: table test over each field asserts that a single-field update serializes exactly that field plus `accountId` and `bucketId`.
- **R6.** `BucketUpdate` MUST distinguish keep from clear for `bucketInfo`, `corsRules` and `lifecycleRules`: `None` omits the key; `Some(empty)` sends `{}` or `[]` — Verify: serialization test asserts `None` yields no key and `Some(vec![])` yields `"corsRules":[]`.
- **R7.** `update` MUST accept an optional `if_revision_is` and send it as `ifRevisionIs`; a service 412/`conflict` MUST surface as a distinct conflict error and MUST NOT be retried — Verify: mock returns the conflict response and the test asserts `Error::is_conflict()` and one call.
- **R8.** `delete(bucket_id)` MUST POST `b2_delete_bucket` and MUST NOT swallow a `cannot_delete_non_empty_bucket` error — Verify: test asserts the B2 code is preserved on the returned error via `b2_code()`.
- **R9.** All bucket calls MUST go through the shared executor so a non-upload 401 refreshes the session once and 408/429/5xx retry per Core SDKs §9, and the `accountId` MUST come from the session — Verify: barrier test reuses the transport-auth refresh harness and asserts exactly one authorize across a bucket call that gets `expired_auth_token`.

## Design

`src/buckets/` holds `BucketsClient` (a view over `ClientInner`), `Bucket` (ID, name, revision and the parsed settings), `BucketCreate`, `BucketUpdate` and `BucketFilter`. Wire request and response structs live in `core-types` and are `#[non_exhaustive]`; `BucketType` is an extensible enum with a catch-all variant. `BucketUpdate` fields are `Option<T>` and serialized with `skip_serializing_if = "Option::is_none"`, so absence is the keep signal and an empty collection is the clear signal. Each method is an `async fn` that builds a request and calls the shared executor; none holds a lock across an await.

Per-setting specs add typed fields (`CorsRule`, `LifecycleRule`, `ReplicationConfiguration`, `DefaultRetention`) to `BucketCreate` and `BucketUpdate`; this spec owns the request envelope and the keep/clear rule they all inherit.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Offline unit-testable | R1-R9 via the `HttpTransport` mock |
| Async, `Send`, shared session | R9 (shared executor) and the `Client` guarantees in transport-auth |
| nil keeps / empty clears | R5, R6 |
| Name rules not duplicated | R1 (service error surfaced, not re-validated) |
| Key-scoped visibility | R3 (list parses what the service returns) |

## Open questions from the intent

- `get` by name: resolved, `b2_list_buckets` with `bucketName`. (R4)
- `ifRevisionIs`: resolved, exposed as an optional field. (R7)

## Areas of concern

1. Treating `create` as idempotent hides a settings mismatch: a caller who expects its CORS rules to be applied gets an existing bucket without them. Owner: Applied AI. Covered by R2 reporting `existed`.
2. Serialization of keep versus clear is the most likely silent-data-loss bug (an empty list sent when the caller meant keep). Owner: Applied AI. Covered by R5 and R6 and a surviving-mutant gate on the skip condition.
3. `delete` is destructive and irreversible; the SDK does no confirmation. Owner: caller; documented in the method docs.
