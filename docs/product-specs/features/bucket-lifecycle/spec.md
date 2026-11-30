---
type: Spec
title: "Bucket lifecycle rules"
description: "Numbered requirements and design for typed lifecycle rules on bucket create and update."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-lifecycle/intent.md
---

# Spec: Bucket lifecycle rules
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `bucket.lifecycle`.

## What it does
Serializes a list of `LifecycleRule` into `lifecycleRules` on create and update, parses them from list/get, and keeps or clears them per the `bucket-crud` rule. It validates each rule locally: a rule must set at least one day count, and day counts must be positive.

## What it does not do
No evaluation of when a rule fires and no preview of which files it will delete; no per-file expiry; no Object Lock interaction (`bucket-default-lock` and the lock capabilities govern retention, and locked versions are not removed by a rule before retention ends). No helper that edits one rule in place.

## Limits & caveats
A lifecycle rule deletes data irreversibly and the SDK cannot undo it, so an empty `fileNamePrefix` (the whole bucket) is accepted but documented as high risk. Rules replace the whole list; resend all of them to change one. Rules act on the service's schedule, not at request time, so a successful update does not mean anything has been deleted yet. The simulator does not enforce lifecycle policy.

Sources: Core SDKs page §9 (defaults); the Blazer usage guide ("Work with buckets" and the matching
reference rows); the B2 Native API v4 bucket endpoints. Where the usage guide and the Core SDKs page
disagree, the Core SDKs page wins.

## Requirements

- **R1.** `LifecycleRule` MUST serialize to `fileNamePrefix`, `daysFromUploadingToHiding`, `daysFromHidingToDeleting` and `daysFromStartingToCancelingUnfinishedLargeFiles`, with unused day counts serialized as `null` — Verify: serde round-trip test against a verbatim v4 `lifecycleRules` fixture including `null` counts.
- **R2.** `BucketCreate::lifecycle_rules` MUST send `lifecycleRules` on `b2_create_bucket` — Verify: unit test asserts the request body.
- **R3.** `BucketUpdate::lifecycle_rules` of `None` MUST omit the key (keep) — Verify: serialization test asserts absence.
- **R4.** `BucketUpdate::lifecycle_rules` of `Some(vec![])` MUST send `"lifecycleRules":[]` (clear) — Verify: serialization test asserts the empty array.
- **R5.** A rule with all three day counts unset, or any day count of zero, MUST be rejected with `InvalidConfig` before sending — Verify: table test asserts `InvalidConfig` and zero transport calls.
- **R6.** `list`/`get` MUST parse lifecycle rules, treating a JSON `null` day count as `None` — Verify: parse test with mixed `null` and numeric counts.
- **R7.** Two rules with the same `fileNamePrefix` in one request SHOULD be passed through to the service, which owns overlap policy; the SDK MUST NOT silently dedupe or reorder rules — Verify: test asserts the order and count of rules in the serialized body equal the input.
- **R8.** A service error on rules MUST surface with its B2 code and message — Verify: mock `bad_request` test via `b2_code()`.

## Design

`src/buckets/lifecycle.rs` defines `LifecycleRule` (`#[non_exhaustive]`, `Option<u32>` day counts). `BucketCreate` and `BucketUpdate` gain `lifecycle_rules: Option<Vec<LifecycleRule>>`; `None` is skipped on serialization and `Some(empty)` is sent. Validation is a pure function in `build()`. No new endpoint and no state.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Offline unit-testable | R1-R8 via the mock transport |
| Async, shared session | `bucket-crud` executor path |
| Keep versus clear | R3, R4 |
| Service owns overlap policy | R7 |

## Open questions from the intent

- Append helper: resolved, not provided. (R7)

## Areas of concern

1. Irreversible deletion: a mistaken prefix removes data on the next service pass. Owner: caller; the docs carry a warning and the empty-prefix case is called out.
2. Lost update between concurrent read-modify-write callers; mitigated by `if_revision_is` in `bucket-crud` R7. Owner: Applied AI.
