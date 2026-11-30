---
type: Spec
title: "Native download URLs and download authorizations"
description: "Numbered requirements and design for native download URL construction and b2_get_download_authorization."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/urls-native-download/intent.md
---

# Spec: Native download URLs and download authorizations
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `urls.native_download`.

## What it does
Constructs native download URLs (`{downloadUrl}/file/<bucket>/<name>` and
`{downloadUrl}/b2api/v4/b2_download_file_by_id?fileId=...`) from the session's validated download host, and
calls `b2_get_download_authorization` to obtain a prefix-scoped token. It can return the bare token or a full
URL with the `Authorization` query parameter and an optional `b2ContentDisposition`.

## What it does not do
No SigV4 presigned URLs and no exact single-resource scoping, no revocation of an issued token (it expires),
no public-bucket CDN or custom-domain URL rewriting, no download itself (`files-download-content`), no token
caching.

## Limits & caveats
The authorization lifetime is 1 to 604,800 seconds; the one-week maximum is enforced by B2, while the SDK
locally rejects negative, sub-second and 1000-day-or-longer values and sends zero for the server to reject.
The object URL helper derives its prefix from the object name, so the token also authorizes sibling files
sharing that prefix. The token is a bearer credential: anyone holding it can read the covered files until
expiry. A key needs the `shareFiles` capability.

Sources: Go SDK usage guide, "Share files with a download authorization"; Core SDKs page §9.

## Requirements

- **R1.** `urls().download_url(bucket_name, file_name)` MUST return
  `{downloadUrl}/file/<bucket>/<percent-encoded name>` with `/` preserved and spaces and non-ASCII encoded; it
  MUST use the session's validated download host. — Verify: `native_url_encoding` with `a b/é.txt`, and
  `native_url_uses_session_host`.
- **R2.** `urls().download_url_by_id(file_id)` MUST return
  `{downloadUrl}/b2api/v4/b2_download_file_by_id?fileId=<encoded id>`; an empty ID MUST be rejected. — Verify:
  `native_url_by_id` and `native_url_by_id_rejects_empty`.
- **R3.** `urls().auth_token(bucket, prefix, ttl)` MUST call `b2_get_download_authorization` with `bucketId`,
  `fileNamePrefix` and `validDurationInSeconds`, and return the `authorizationToken` as a redacted
  `DownloadToken`. — Verify: `auth_token_request_body_and_response`.
- **R4.** Lifetime handling: a negative duration, a positive duration under one second, and a duration of 1000
  days or more MUST be rejected locally with `InvalidConfig`; zero MUST be sent as `0` for the server to
  reject; 1..=604,800 seconds MUST be sent unchanged, and values above 604,800 and below 1000 days MUST be
  sent for B2 to reject. — Verify: `auth_token_lifetime_table` covering -1, 0, 0.5s, 1s, 604800s, 604801s,
  1000 days.
- **R5.** `urls().auth_url(bucket, name, ttl, disposition)` MUST derive the prefix from the object name,
  obtain a token (R3), and return the object URL with an `Authorization=<token>` query parameter and, when
  given, a percent-encoded `b2ContentDisposition`; a disposition containing CR/LF MUST be rejected. — Verify:
  `auth_url_includes_token_and_disposition` and `auth_url_rejects_crlf_disposition`.
- **R6.** The returned token and any URL embedding it MUST be wrapped in a redacting type: `Debug` and `Display`
  print a placeholder, and the raw value is available only through an explicit `expose()` method. — Verify:
  `download_token_canary_not_leaked` asserting substring count 0 in `{:?}`, `{}` and error output.
- **R7.** The docs and the type documentation MUST state that the authorization is prefix-scoped and a bearer
  credential, not an exact-resource signed URL. — Verify: `rustdoc_mentions_prefix_scope_and_bearer` as a
  doc-grep check in CI.
- **R8.** A 401 `expired_auth_token` MUST refresh once, and a 401/403 `unauthorized` or missing `shareFiles`
  capability MUST map to a typed `Unauthorized` error without retry. — Verify:
  `auth_token_refreshes_once_on_401` and `auth_token_missing_capability_unauthorized`.
- **R9.** The SDK MUST NOT put the account session token into a built URL; only the download authorization
  token may appear in a URL. — Verify: `built_urls_never_contain_session_token`.

## Design

`UrlClient` is a cheap view over `ClientInner`, like the other sub-clients. URL building is a pure function
over the session's validated download base and uses one shared percent-encoding helper from `core-types`.
`DownloadToken` is a newtype over `String` with redacted `Debug`/`Display` and an `expose()` accessor.
Lifetime validation is a pure `validate_ttl(Duration) -> Result<u64>` function covered by a table test. The
`b2_get_download_authorization` call goes through the standard authenticated JSON path with the single
coalesced 401 refresh.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Lifetime bounds | R4 |
| Prefix-derived, not SigV4 | R5, R7 |
| Bearer credential redacted | R6, R9 |
| Percent-encoded names | R1, R2 |
| Host from validated session | R1 |
| Offline testable | all Verify items via the mock transport |

## Open questions from the intent

- Content disposition restriction: resolved — pass through after CR/LF rejection. (R5)

## Areas of concern

1. Prefix scoping is broader than callers expect: an `auth_url` for one object authorizes its siblings. Owner:
   Applied AI / security reviewer. Covered by R5 and R7.
2. A leaked token cannot be revoked before expiry; short lifetimes are the only mitigation. Owner: Applied AI.
   Covered by R4 and R6.
