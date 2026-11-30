---
type: Spec
title: "Bucket CORS rules"
description: "Numbered requirements and design for typed CORS rules on bucket create and update."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/bucket-cors/intent.md
---

# Spec: Bucket CORS rules
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `bucket.cors`.

## What it does
Serializes a list of `CorsRule` into `corsRules` on `b2_create_bucket` and `b2_update_bucket`, parses the rules from list/get responses, and exposes the keep/clear distinction on update. Rule names must be unique within a bucket and the SDK rejects duplicates before sending.

## What it does not do
No CORS preflight emulation or origin matching in the SDK; no CORS on the S3 compatible API; no separate endpoint (CORS has none, it rides on bucket create/update). Create, list and delete of the bucket itself are in `bucket-crud`.

## Limits & caveats
Rules replace the whole list: updating one rule means resending all of them, so a caller should read the bucket first. The service caps the number of rules and the size of each list; the SDK surfaces the service error rather than hard-coding numbers that may change. The in-crate simulator does not enforce CORS policy (see `client-simulator`).

Sources: Core SDKs page §9 (defaults); the Blazer usage guide ("Work with buckets" and the matching
reference rows); the B2 Native API v4 bucket endpoints. Where the usage guide and the Core SDKs page
disagree, the Core SDKs page wins.

## Requirements

- **R1.** `CorsRule` MUST serialize to the v4 JSON keys `corsRuleName`, `allowedOrigins`, `allowedOperations`, `allowedHeaders` (optional), `exposeHeaders` (optional) and `maxAgeSeconds` — Verify: serde round-trip test against a verbatim v4 `corsRules` fixture.
- **R2.** `BucketCreate::cors_rules(Vec<CorsRule>)` MUST send `corsRules` on `b2_create_bucket` — Verify: unit test asserts the request body contains the rule array.
- **R3.** `BucketUpdate::cors_rules` set to `None` MUST omit `corsRules` so the stored rules are kept — Verify: serialization test asserts the key is absent when unset.
- **R4.** `BucketUpdate::cors_rules` set to `Some(vec![])` MUST send `"corsRules":[]` to clear the rules — Verify: serialization test asserts the empty array is present.
- **R5.** A rule with an empty name, an empty `allowedOrigins` or empty `allowedOperations`, or a duplicate name in one request, MUST be rejected with `InvalidConfig` before any request is sent — Verify: table test asserts `InvalidConfig` and zero transport calls for each case.
- **R6.** `list` and `get` MUST parse `corsRules` into `Vec<CorsRule>`, mapping an unknown operation name to a catch-all enum variant instead of failing — Verify: parse test with an unrecognized operation string asserts `Other(..)` and success.
- **R7.** `maxAgeSeconds` MUST be an unsigned integer and serialize as a JSON number — Verify: compile-time and serde test; a negative value is unrepresentable.
- **R8.** A service rejection of a rule MUST surface the B2 code and message through the shared `Error` unchanged — Verify: mock returns a `bad_request` with a message and the test asserts `b2_code()` and the message text.

## Design

`src/buckets/cors.rs` defines `CorsRule` (`#[non_exhaustive]`, builder-style constructor) and `CorsOperation` (extensible enum). `BucketCreate` and `BucketUpdate` in `src/buckets/` gain a `cors_rules` field typed `Option<Vec<CorsRule>>`; the keep/clear rule is the one defined in `bucket-crud`. Local validation is a pure function run in the builder's `build()`, before any async call.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Offline unit-testable | R1-R8 via the mock transport |
| Async, shared session | Reuses the `bucket-crud` executor path |
| Keep versus clear | R3, R4 |
| Fields per v4 schema | R1, R6 |

## Open questions from the intent

- Local validation scope: resolved, only non-empty and unique-name checks. (R5)

## Areas of concern

1. Because rules replace the full list, a read-modify-write race between two callers can drop a rule. Owner: Applied AI; mitigated by `if_revision_is` in `bucket-crud` R7.
2. Overly permissive `allowedOrigins` (`*`) is a security choice the SDK does not block. Owner: caller; documented.
