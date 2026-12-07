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

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: explicit clear removed the default and left Object Lock enabled
(#49). Setting governance days and compliance years passed live. Zero duration was rejected
locally in the live-mode run. Incomplete-setting validation remains offline evidence.
[Demo evidence](../../live-verification.md#bucket-settings-and-keys).

## What it does
Sends `fileLockEnabled` on create and update, sends `defaultRetention` (`mode`, `period.duration`, `period.unit`) on update only, parses `fileLockConfiguration` on list/get, and allows clearing the default retention with an explicit clear value. An omitted update keeps the stored default. Matching blazer, `create` does not forward default retention (Go guide "Work with buckets"; `b2/b2.go:546-547,571`): configure it with `update` after creating a lock-enabled bucket.

## What it does not do
Does not set retention or legal hold on a file (`lock-per-file-retention`, `lock-legal-hold`); does not request governance bypass (`lock-bypass-governance`); does not disable Object Lock once enabled; no encryption defaults (`enc-sse-b2`).

## Limits & caveats
Default retention applies only to files uploaded after it is set, and a per-file retention given at upload overrides it. Compliance retention cannot be shortened or removed by anyone, so a mistaken compliance default on a long period is not recoverable by the SDK. Setting default retention requires Object Lock to be enabled on the bucket and the `writeBucketRetentions` capability (blazer `b2/b2.go:326-327`). Object Lock cannot be enabled on a restricted bucket (for example snapshot) or one with a source replication configuration (`b2/b2.go:337-338`). The simulator applies default retention at upload and copy; its 365-day year convention follows the sibling simulator and is not live-verified.

Sources: Core SDKs page §9 (defaults); the Blazer usage guide ("Work with buckets" and the matching
reference rows); the B2 Native API v4 bucket endpoints. Where the usage guide and the Core SDKs page
disagree, the Core SDKs page wins. Wire shapes and behavior were verified against blazer
(`internal/b2types/b2types.go`, `b2/b2.go`, `b2/baseline.go`, `base/base.go`; path:line cited per requirement);
Rust-specific choices are verified as described by each requirement.

## Requirements

- **R1.** `BucketCreate::file_lock_enabled(true)` MUST send `fileLockEnabled: true` on `b2_create_bucket`; `false` is omitted (blazer `internal/b2types/b2types.go:98`, `omitempty`) — Verify: unit test asserts the request body.
- **R2.** `DefaultRetention` MUST serialize as `{"mode": "governance"|"compliance", "period": {"duration": N, "unit": "days"|"years"}}` (blazer `b2types.go:561-576`, carried as plain strings; the live demo verified governance in days and compliance in years) and `BucketUpdate` MUST send it when set. `BucketCreate` MUST NOT carry a default-retention field and `b2_create_bucket` MUST NOT include `defaultRetention`, matching blazer v0.10.1 (the Go guide and `b2/b2.go:546-547,571`) — Verify: serde test against a verbatim v4 fixture, an update-body assertion, and a create-body assertion that `defaultRetention` is absent for a lock-enabled create (the create builder has no method to set it, checked at compile time).
- **R3.** `BucketUpdate::default_retention` of `None` (`Keep`) MUST omit the key (blazer `b2types.go:180`, `b2/baseline.go:473-484`); an explicit `Clear` value MUST send `"defaultRetention":{"mode":null}`. — Verify: serialization tests for keep and clear. The [live verification](../../live-verification.md#bucket-settings-and-keys) run (#49) confirmed that B2 clears the default while leaving Object Lock enabled.
- **R4.** `list`/`get` MUST parse `fileLockConfiguration` as the envelope `{"isClientAuthorizedToRead": bool, "value": {"isFileLockEnabled": bool, "defaultRetention": {"mode": string|null, "period": {"duration": N, "unit": string|null}|null}}}` (blazer `internal/b2types/b2types.go:132-148`; `b2/update_cors_name_test.go` fixture shows `"defaultRetention":{"mode":null,"period":null}`), expose a hidden configuration (`isClientAuthorizedToRead: false`, key lacks `readBucketRetentions`) as distinct from "not enabled", treat a `null` mode or unit as no default retention (`base/base.go:950-967`), and map an unknown mode string to a catch-all variant — Verify: parse test with a compliance bucket, a null-mode bucket, a hidden envelope and an unknown mode.
- **R5.** A retention period of zero MUST be rejected locally with `InvalidConfig`; mode and period MUST be set together. The live-mode run exercised zero-day and zero-year rejection locally. Incomplete-setting validation remains offline coverage — Verify: table test over zero duration and mode-without-period.
- **R6.** The SDK MUST NOT send `fileLockEnabled: false` and `BucketUpdate` MUST offer no disable path; on update `fileLockEnabled: true` is sent only to enable (blazer `b2/baseline.go:496-500` sends it only when enabling a bucket that does not have it) — Verify: compile-time API check (no such method) and a test that an update of an already-locked bucket omits `fileLockEnabled`.
- **R7.** A service error such as Object Lock not enabled MUST surface its B2 code and message — Verify: mock returns the error and the test asserts `b2_code()`.
- **R8.** These settings MUST NOT alter per-file retention or legal hold calls and MUST NOT call `b2_update_file_retention` — Verify: mock panics on file-retention endpoints and the test passes.

## Design

`src/buckets/lock.rs` defines `DefaultRetention` (`mode: RetentionMode`, `period: RetentionPeriod`), an extensible `RetentionMode`, and `RetentionPeriod` with a `Days(u32)` / `Years(u32)` unit enum; `RetentionMode` is shared with the file-level lock specs through `core-types`. `BucketCreate` gains `file_lock_enabled` only; `BucketUpdate` gains `file_lock_enabled` and `default_retention` (an update enum of `Keep` (default), `Set(DefaultRetention)`, `Clear`). Validation occurs in the typed constructor and before bucket requests. Existing raw response fields remain available alongside a typed accessor. A request to enable Object Lock reads the bucket by ID; if the envelope is hidden or the read fails, it returns a typed unreadable-state error and sends no update. The update carries the read revision unless the caller supplied one. Public optional enable flags treat false as omitted and cannot send a disable request. The service owns the upper retention bound, including conversion of years.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Offline unit-testable | R1-R8 via the mock transport |
| Async, shared session | `bucket-crud` executor path |
| Keep versus clear | R3 |
| Never weaken protection | R6 |

## Open questions from the intent

- Default retention on create: decided, not sent; set it with `update` after create, as blazer v0.10.1 does (R2). The earlier proposal to diverge is withdrawn.
- Clear form: `{"mode":null}`, verified live in R3.

## Areas of concern

1. A wrong compliance default is permanent for affected files. Owner: caller; the docs warn and a review gate on examples applies.
2. A future change that adds default retention to the create body would diverge from blazer v0.10.1 and from what the Go guide documents. Owner: Applied AI; R2 asserts the create body omits it.
