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
From: [intent](../../../product-specs/features/bucket-cors/intent.md) (Felipe Fumero). Status: ready for review.
Covers capability: `bucket.cors`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: create/read, two-rule replacement, keep/clear and max age zero. The
live-mode run also passed local invalid-rule checks, including duplicates. Exact no-request proof
remains offline.
[Demo evidence](../../live-verification.md#bucket-settings-and-keys).

## What it does
Serializes a list of `CorsRule` into `corsRules` on `b2_create_bucket` and `b2_update_bucket`, parses the rules from list/get responses, and exposes the keep/clear distinction on update. Rule names must be unique within a bucket and the SDK rejects duplicates before sending (local validation, exercised in the live-mode demo).

## What it does not do
No CORS preflight emulation or origin matching in the SDK; no CORS on the S3 compatible API; no separate endpoint (CORS has none, it rides on bucket create/update). Create, list and delete of the bucket itself are in `bucket-crud`.

## Limits & caveats
Rules replace the whole list: updating one rule means resending all of them, so a caller should read the bucket first. The service caps the number of rules and the size of each list; the SDK surfaces the service error rather than hard-coding numbers that may change. The in-crate simulator does not enforce CORS policy (see `client-simulator`).

Sources: Core SDKs page §9 (defaults); the Blazer usage guide ("Work with buckets" and the matching
reference rows); the B2 Native API v4 bucket endpoints. Where the usage guide and the Core SDKs page
disagree, the Core SDKs page wins. Wire shapes were verified against blazer [blazer b2types](https://github.com/Backblaze/blazer/blob/main/internal/b2types/b2types.go)
(path:line cited per requirement); Rust-specific choices are verified as described by each requirement.

## Requirements

- **R1.** `CorsRule` MUST serialize to the v4 JSON keys `corsRuleName`, `allowedOrigins`, `allowedOperations`, `allowedHeaders`, `exposeHeaders` and `maxAgeSeconds`; empty lists and an unset `maxAgeSeconds` are omitted (blazer `internal/b2types/b2types.go:578-585`, every field `omitempty`, verified against [blazer CORS test](https://github.com/Backblaze/blazer/blob/main/b2/update_cors_name_test.go)) — Verify: serde round-trip test against a verbatim v4 `corsRules` fixture.
- **R2.** a typed `BucketCreate::with_cors_rules(Vec<CorsRule>)` setter MUST send `corsRules` on `b2_create_bucket` — Verify: unit test asserts the request body contains the rule array.
- **R3.** the existing `BucketUpdate::cors_rules` field set to `None` MUST omit `corsRules` so the stored rules are kept (blazer `b2/b2.go:319-322`, `b2types.go:179`) — Verify: serialization test asserts the key is absent when unset.
- **R4.** `BucketUpdate::cors_rules` set to `Some(vec![])` MUST send `"corsRules":[]` to clear the rules (blazer `b2/b2.go:319-322`: a non-nil empty slice clears) — Verify: serialization test asserts the empty array is present.
- **R5.** A rule with an empty name, an empty `allowedOrigins` or empty `allowedOperations`, a missing `maxAgeSeconds`, or a duplicate name in one request, MUST be rejected with `InvalidConfig` before any request is sent. The live-mode demo exercised local validation. Request counts remain offline coverage. origin patterns and operation names are NOT validated locally — Verify: table test asserts `InvalidConfig` and zero transport calls for each case.
- **R6.** `list` and `get` MUST parse `corsRules` into `Vec<CorsRule>`, mapping an unknown operation name to a catch-all enum variant instead of failing (blazer carries operations as plain strings, `b2types.go:581`, so it never fails on an unknown one) — Verify: parse test with an unrecognized operation string asserts `Other(..)` and success.
- **R7.** `maxAgeSeconds` MUST be `Option<u32>` and serialize as a JSON number; `None` is accepted when parsing older responses but rejected before a create or update because the [B2 CORS documentation](https://www.backblaze.com/docs/cloud-storage-cross-origin-resource-sharing-rules) requires it. `Some(0)` is serialized as zero, a valid value; a negative value is unrepresentable — Verify: compile-time and serde test.
- **R8.** A service rejection of a rule MUST surface the B2 code and message through the shared `Error` unchanged — Verify: mock returns a `bad_request` with a message and the test asserts `b2_code()` and the message text.

## Design

`src/buckets/cors.rs` defines documented `CorsRule` and `CorsOperation` types behind the
`unstable-data-plane` feature. Constructors accept name, origins, operations and max age; setters
cover optional headers. `Other(String)` round-trips an unknown operation verbatim. Existing raw
`Vec<Value>` request and response fields remain available. Typed `with_cors_rules` helpers encode
rules into the existing request fields, and a typed bucket accessor parses the response while
preserving unknown members. Both `create` and `update` validate the full raw rule list before any
transport request, including the create existence lookup. A public rustdoc example demonstrates
construction, keep versus clear, unknown operations and `InvalidConfig`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Offline unit-testable | R1-R8 via the mock transport |
| Async, shared session | Reuses the `bucket-crud` executor path |
| Keep versus clear | R3, R4 |
| Fields per v4 schema | R1, R6 |

## Open questions from the intent

- Local validation scope: decided, non-empty required fields, max age present, and unique names. The local checks passed in live mode. (R5)

## Areas of concern

1. Because rules replace the full list, a read-modify-write race between two callers can drop a rule. Owner: Applied AI; mitigated by `if_revision_is` in `bucket-crud` R7.
2. Overly permissive `allowedOrigins` (`*`) is a security choice the SDK does not block. Owner: caller; documented.
