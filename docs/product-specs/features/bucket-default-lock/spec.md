---
type: Spec
title: "Bucket default Object Lock"
description: "Numbered requirements and design for default Object Lock settings on bucket create and update."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-default-lock/intent.md
---

# Spec: Bucket default Object Lock
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `lock.bucket_default`.

## What it does
Sends `fileLockEnabled` and `defaultRetention` (`mode`, `period.duration`, `period.unit`) on create and update, parses `fileLockConfiguration` on list/get, and allows clearing the default retention with an explicit unset value. Unset keeps the stored default.

## What it does not do
Does not set retention or legal hold on a file (`lock-per-file-retention`, `lock-legal-hold`); does not request governance bypass (`lock-bypass-governance`); does not disable Object Lock once enabled; no encryption defaults (`enc-sse-b2`).

## Limits & caveats
Default retention applies only to files uploaded after it is set, and a per-file retention given at upload overrides it. Compliance retention cannot be shortened or removed by anyone, so a mistaken compliance default on a long period is not recoverable by the SDK. Setting default retention requires Object Lock to be enabled on the bucket. The simulator does not enforce retention.

Sources: Core SDKs page §9 (defaults); the Blazer usage guide ("Work with buckets" and the matching
reference rows); the B2 Native API v4 bucket endpoints. Where the usage guide and the Core SDKs page
disagree, the Core SDKs page wins.

## Requirements

- **R1.** `BucketCreate::file_lock_enabled(true)` MUST send `fileLockEnabled: true` on `b2_create_bucket` — Verify: unit test asserts the request body.
- **R2.** `DefaultRetention` MUST serialize as `{"mode": "governance"|"compliance", "period": {"duration": N, "unit": "days"|"years"}}` and `BucketCreate` MUST send it when set — Verify: serde test against a verbatim v4 fixture and a create-body assertion.
- **R3.** `BucketUpdate::default_retention` of `None` MUST omit the key; an explicit `Clear` value MUST send the service's no-retention form (`"defaultRetention":{"mode":null}`) — Verify: serialization tests for unset and clear.
- **R4.** `list`/`get` MUST parse `fileLockConfiguration` (`isFileLockEnabled`, `defaultRetention`) and map an unknown mode string to a catch-all variant — Verify: parse test with a compliance bucket and an unknown mode.
- **R5.** A retention period of zero MUST be rejected locally with `InvalidConfig`; mode and period MUST be set together — Verify: table test over zero duration and mode-without-period.
- **R6.** The SDK MUST NOT send `fileLockEnabled: false` once a bucket is known to have it enabled, and `BucketUpdate` MUST offer no disable path — Verify: compile-time API check (no such method) and a test that a parsed locked bucket cannot produce a false value.
- **R7.** A service error such as Object Lock not enabled MUST surface its B2 code and message — Verify: mock returns the error and the test asserts `b2_code()`.
- **R8.** These settings MUST NOT alter per-file retention or legal hold calls and MUST NOT call `b2_update_file_retention` — Verify: mock panics on file-retention endpoints and the test passes.

## Design

`src/buckets/lock.rs` defines `DefaultRetention` (`mode: RetentionMode`, `period: RetentionPeriod`), an extensible `RetentionMode`, and `RetentionPeriod` with a `Days(u32)` / `Years(u32)` unit enum; `RetentionMode` is shared with the file-level lock specs through `core-types`. `BucketCreate` and `BucketUpdate` gain `file_lock_enabled` and `default_retention` (an update enum of `Keep` (default), `Set(DefaultRetention)`, `Clear`). Validation is a pure function in `build()`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Offline unit-testable | R1-R8 via the mock transport |
| Async, shared session | `bucket-crud` executor path |
| Keep versus clear | R3 |
| Never weaken protection | R6 |

## Open questions from the intent

- Default retention on create: resolved, sent (divergence from Go v0.10.1 noted). (R2)

## Areas of concern

1. A wrong compliance default is permanent for affected files. Owner: caller; the docs warn and a review gate on examples applies.
2. Divergence from the Go SDK on create forwarding must stay covered by a test so it is not reverted. Owner: Applied AI; R2.
