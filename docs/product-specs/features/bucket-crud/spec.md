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

Bucket CRUD is available without the feature. Typed settings have their own preview notes.

**Evidence.** Verified live: repeated create reported `existed` and kept the existing settings. An
opt-in stale revision returned a classified conflict. Duplicate-name races, omitted request fields
and request counts remain offline coverage.
[Demo evidence](../../live-verification.md#bucket-settings-and-keys).

## What it does
Creates a bucket (`b2_create_bucket`), lists the buckets visible to the key with an optional name, ID or type filter (`b2_list_buckets`), looks a bucket up by name, updates a bucket (`b2_update_bucket`) sending only supplied fields, and deletes an empty bucket (`b2_delete_bucket`). `create` first looks the name up with `b2_list_buckets`; if a same-name bucket exists it returns that bucket without creating or reapplying attributes, matching the Go SDK's `NewBucket` (blazer `b2/b2.go:550-564`).

## What it does not do
No per-setting helpers: CORS, lifecycle, replication and default lock are specified in `bucket-cors`, `bucket-lifecycle`, `bucket-replication-config` and `bucket-default-lock`, and use this update path. No deletion of a non-empty bucket and no object purge. No notification rules (`bucket-notification-rules`). No S3 API.

## Limits & caveats
`delete` fails while the bucket holds any file version or unfinished large file; emptying it is the caller's job. Because create is idempotent on name, a caller cannot tell from the return value whether the attributes it passed were applied, so `create` also reports whether the bucket already existed (verified live in R2). `update` is normally last-writer-wins unless the caller passes `ifRevisionIs`; Object Lock enablement and partial replication read-modify-write paths can pin the observed revision when the caller did not supply one (see those feature specs). A key limited to a bucket can read and update it only within its capabilities (`listBuckets`, `writeBuckets`; blazer `b2/replication.go:120-122`, `x/b2sim/sim.go:316`). `bucketType` values are `allPublic`, `allPrivate` and `snapshot` (blazer `b2/b2.go:297-299`).

Sources: Core SDKs page §9 (defaults); the Blazer usage guide ("Work with buckets" and the matching
reference rows); the B2 Native API v4 bucket endpoints. Where the usage guide and the Core SDKs page
disagree, the Core SDKs page wins. Wire shapes below were verified against blazer
`internal/b2types/b2types.go` and `base/base.go` (path:line cited per requirement); Rust-specific choices are verified as described by each requirement.

## Requirements

- **R1.** `BucketsClient::create(name, BucketCreate)` MUST POST `b2_create_bucket` with `accountId`, `bucketName` and `bucketType` (`allPublic`, `allPrivate`; default `allPrivate`), plus `bucketInfo`, `lifecycleRules`, `corsRules`, `fileLockEnabled`, `defaultServerSideEncryption` and `replicationConfiguration` when set (blazer `internal/b2types/b2types.go:91-101`), and MUST return the created `Bucket` with `bucketId`, `revision` and the stored settings (`b2types.go:103-117`). Unset optional keys are omitted from the body (recommendation, blazer silent, unverified live: Go serializes nil `bucketInfo`/`lifecycleRules` as `null`, which adds nothing) — Verify: unit test against a verbatim v4 create fixture asserts the request body fields and the parsed `bucketId`.
- **R2.** `create` MUST first POST `b2_list_buckets` with `bucketName`; if a bucket whose name matches exactly is returned, `create` MUST return it with `existed = true` and MUST send neither `b2_create_bucket` nor `b2_update_bucket` (blazer `b2/b2.go:550-564`); otherwise it MUST create and return `existed = false`. The live demo observed `existed = true` for a repeated create and confirmed the stored attributes were preserved. A `duplicate_bucket_name` 409 from a create racing another creator surfaces as the service error and MUST NOT be retried (recommendation, blazer silent, unverified live) — Verify: mock returns a list hit and the test asserts one list call, zero create calls, zero update calls and `existed == true`; a second test with an empty list asserts one list call then one create call and `existed == false`.
- **R3.** `list(filter)` MUST POST `b2_list_buckets` with `accountId` and the optional `bucketId`, `bucketName` and `bucketTypes` filters (blazer `b2types.go:157-161`) and parse every bucket, including `corsRules`, `lifecycleRules`, `bucketInfo`, `revision`, `defaultServerSideEncryption`, and the read-authorization envelopes `fileLockConfiguration` and `replicationConfiguration`, each `{isClientAuthorizedToRead, value}` (blazer `b2types.go:112-117,132-148,590-594`); a top-level `defaultRetention` string is not relied on. Unknown bucket types MUST map to a catch-all enum variant — Verify: unit test parses a fixture with a snapshot-type bucket and a bucket with every setting populated.
- **R4.** `get(name)` MUST resolve a bucket by name via `b2_list_buckets` with `bucketName`, MUST accept only a result whose `bucketName` equals `name`, and MUST return a typed `NotFound` error otherwise (blazer `b2/b2.go:522-541`) — Verify: test with an empty-list fixture and one with a different-name bucket asserts `Error::is_not_found()`.
- **R5.** `update(bucket_id, BucketUpdate)` MUST serialize only fields set to `Some`; fields that are `None` MUST be absent from the JSON body, and the bucket ID MUST come from the handle — Verify: table test over each field asserts that a single-field update serializes exactly that field plus `accountId` and `bucketId`.
- **R6.** `BucketUpdate` MUST distinguish keep from clear for `bucketInfo`, `corsRules` and `lifecycleRules`: `None` omits the key; `Some(empty)` sends `{}` or `[]` (blazer `b2types.go:171-177`, `internal/b2types/update_bucket_request_test.go`). This rule is specific to those three fields; `fileLockEnabled`, `defaultRetention` and `replicationConfiguration` have their own rules in their specs — Verify: serialization test asserts `None` yields no key and `Some(vec![])` yields `"corsRules":[]`.
- **R7.** `update` MUST accept an optional `if_revision_is` and send it as `ifRevisionIs` (blazer `b2types.go:177`; zero/absent omits it); a service HTTP 409 (`conflict`) MUST surface as a distinct conflict error (`Error::is_conflict()`; blazer maps 409 to `isUpdateConflict` at `b2/baseline.go:525-530`, and the simulator returns 409 `conflict` at `x/b2sim/sim.go:400-402`) and MUST NOT be retried. It is 409, not 412. Blazer's `Bucket.Update` always sends the handle's cached revision (`base/base.go:1141`); the Rust option is normally opt-in and callers pass `bucket.revision()` for the same behavior; Object Lock enablement and partial replication may pin the revision during their required read-modify-write (recommendation, blazer silent, unverified live on the opt-in) — Verify: mock returns 409 `conflict` and the test asserts `Error::is_conflict()` and one call.
- **R8.** `delete(bucket_id)` MUST POST `b2_delete_bucket` with `accountId` and `bucketId` (blazer `b2types.go:152-155`) and MUST NOT swallow a `cannot_delete_non_empty_bucket` error (HTTP 400; blazer simulator `x/b2sim/sim.go:440-444`) — Verify: test asserts the B2 code is preserved on the returned error via `b2_code()`.
- **R9.** All bucket calls MUST go through the shared executor so a non-upload 401 refreshes the session once and 408/429/5xx retry per Core SDKs §9, and the `accountId` MUST come from the session — Verify: barrier test reuses the transport-auth refresh harness and asserts exactly one authorize across a bucket call that gets `expired_auth_token`.
- **R10.** `list` without a name filter MUST honor key scope as blazer does: a key restricted to one bucket sends that bucket's ID as `bucketId`; a key restricted to several buckets issues one request per allowed bucket ID and merges the results; the SDK MUST NOT send an unfiltered request for a restricted key (the service answers 401). The allowed bucket IDs come from the session's authorize response (blazer `base/base.go:1238-1261`) — Verify: mock session with two allowed buckets asserts two list calls each carrying one `bucketId`, and a one-bucket session asserts one call carrying that ID.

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
| Key-scoped visibility | R3, R10 (list parses what the service returns, scoped per allowed bucket) |

## Open questions from the intent

- `get` by name: decided, `b2_list_buckets` with `bucketName` plus an exact-name check, per blazer `b2/b2.go:522-541`. (R4)
- `ifRevisionIs`: decided, exposed as an optional field named `ifRevisionIs` on the wire, conflict is 409. (R7)
- `existed` on create: decided, kept as an additive return; verified live. (R2)

## Areas of concern

1. Treating `create` as idempotent hides a settings mismatch: a caller who expects its CORS rules to be applied gets an existing bucket without them. Owner: Applied AI. Covered by R2 reporting `existed`.
2. Serialization of keep versus clear is the most likely silent-data-loss bug (an empty list sent when the caller meant keep). Owner: Applied AI. Covered by R5 and R6 and a surviving-mutant gate on the skip condition.
3. `delete` is destructive and irreversible; the SDK does no confirmation. Owner: caller; documented in the method docs.
