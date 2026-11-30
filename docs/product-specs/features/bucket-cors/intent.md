---
type: Intent
title: "Bucket CORS rules"
description: "Set and clear browser cross-origin (CORS) rules on a bucket through bucket create and update."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Bucket CORS rules
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Browser applications that read from or write to B2 directly need CORS rules on the bucket. Without a typed representation, callers hand-build the `corsRules` JSON and get the keep-versus-clear distinction wrong: resending nothing keeps the rules, an empty list removes them. The Go SDK carries `CORSRule` in `BucketAttrs` and forwards it on create and update.

## Proposed outcome
A typed `CorsRule` accepted by `BucketCreate` and `BucketUpdate`, and parsed back on `list` and `get`, with validation that catches malformed rules before the request. `None` keeps the stored rules; an explicit empty list clears them.

## Affected users and APIs
- Rust applications and tools that provision or inspect B2 buckets.
- `Client::buckets()` and the wire types in `core-types`.
- `corsRules` on `b2_create_bucket` and `b2_update_bucket`; `corsRules` in `b2_list_buckets` responses.
- Depends on `bucket-crud` for the request envelope.

## Constraints
- Unit-testable offline through the injected `HttpTransport` mock; no live account needed for the default suite.
- Async-only (tokio); every public future is `Send`. Reuses the `Client` session, retries and error type from `foundation/transport-auth` and `foundation/errors-retries`.
- Rule fields follow the v4 schema, as blazer serializes it (`internal/b2types/b2types.go:578-585`): `corsRuleName`, `allowedOrigins`, `allowedHeaders`, `allowedOperations`, `exposeHeaders`, `maxAgeSeconds`; blazer omits each when empty or zero.
- Operation names are an extensible enum (`b2_download_file_by_id`, `b2_download_file_by_name`, `b2_upload_file`, `b2_upload_part`, plus the S3 operation names the service accepts).

## Open questions
All resolved; decisions are normative in `spec.md`.
- Local validation scope: resolved. Blazer validates nothing locally for CORS rules (`b2/baseline.go:304-319` only converts them). The SDK checks non-empty rule name, non-empty `allowedOrigins`, non-empty `allowedOperations` and unique names before sending; recommendation (blazer silent), because the service rejects those requests anyway and no request blazer can send is blocked. Origin patterns and operation names are not validated. Spec R5.
