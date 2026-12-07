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

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: native URL results and prefix authorization, including the quoted
content-disposition case. Serialization edge cases remain offline coverage.
[Demo evidence](../../live-verification.md#files-and-native-urls).

## What it does
Constructs native download URLs (`{downloadUrl}/file/<bucket>/<name>` and
`{downloadUrl}/b2api/v4/b2_download_file_by_id?fileId=...`) from the session's validated download host, and
calls `b2_get_download_authorization` to obtain a prefix-scoped token. It can return the bare token or a full
by-name URL with the `Authorization` query parameter and an optional `b2ContentDisposition`.

## What it does not do
No SigV4 presigned URLs and no exact single-resource scoping, no revocation of an issued token (it expires),
no public-bucket CDN or custom-domain URL rewriting, no token embedded in a by-ID URL, no download itself
(`files-download-content`), no token caching.

## Limits & caveats
The authorization lifetime is 1 to 604,800 seconds; the one-week maximum is enforced by B2, while the SDK
locally rejects a positive sub-second duration and any duration of 1000 days or more, truncates fractional
seconds, and sends zero for the server to reject (blazer `base/base.go` `validDurationSeconds`). The lifetime
type is `std::time::Duration`, so negative values cannot occur. The object URL helper uses the full object name
as the prefix (blazer `Object.AuthURL`), so the token also authorizes every file whose name starts with that
name, such as `a.txt.bak` for `a.txt`. The token is a bearer credential: anyone holding it can read the covered
files until expiry. A key needs the `shareFiles` capability (B2 API docs). Token issuance was verified live with a key permitted to share files. The missing-capability case remains unverified live. The content
disposition, when given, is part of the authorization request and of the returned URL.

Sources: blazer `b2/b2.go` (`AuthToken`, `AuthURL`, `Object.URL`), `base/base.go` (`GetDownloadAuthorization`,
`validDurationSeconds`, `ErrInvalidDuration`), `internal/b2types/b2types.go`
(`GetDownloadAuthorizationRequest`, `GetDownloadAuthorizationResponse`); Go SDK usage guide, "Share files with a
download authorization"; Core SDKs page §9.

## Requirements

- **R1.** `urls().download_url(bucket_name, file_name)` MUST return
  `{downloadUrl}/file/<bucket>/<percent-encoded name>` with `/` preserved between segments, each segment
  path-escaped, `+` encoded as `%2B`, spaces as `%20` and non-ASCII as UTF-8 percent escapes (blazer
  `Object.URL`); it MUST use the session's validated download host. — Verify: `native_url_encoding` with
  `a b+c/é.txt` expecting `a%20b%2Bc/%C3%A9.txt`, and `native_url_uses_session_host`.
- **R2.** `urls().download_url_by_id(file_id)` MUST return
  `{downloadUrl}/b2api/v4/b2_download_file_by_id?fileId=<query-escaped id>` (blazer `DownloadFileByIDWithSSEC`
  URL form) and carries no token; an empty ID MUST be rejected with `InvalidConfig` (local check is a
  recommendation). — Verify: `native_url_by_id` and `native_url_by_id_rejects_empty`.
- **R3.** `urls().auth_token(bucket, prefix, ttl)` MUST call `b2_get_download_authorization` (POST
  `{apiUrl}/b2api/v4/b2_get_download_authorization`, session token in `Authorization`) with JSON `bucketId`,
  `fileNamePrefix` and `validDurationInSeconds` (and `b2ContentDisposition` only when a disposition is
  supplied, omitted otherwise), and return the response's `authorizationToken` as a redacted `DownloadToken`.
  The response's `bucketId` and `fileNamePrefix` are ignored. — Verify:
  `auth_token_request_body_and_response`.
- **R4.** Lifetime handling: a positive duration under one second and a duration of 1000 days or more MUST be
  rejected locally with `InvalidConfig` before any request; zero MUST be sent as `0` for the server to reject;
  1..=604,800 seconds MUST be sent unchanged, a fractional duration at or above one second MUST truncate to
  whole seconds, and values above 604,800 and below 1000 days MUST be sent for B2 to reject. A negative value
  cannot be expressed (`std::time::Duration`). — Verify: `auth_token_lifetime_table` covering 0, 0.5s, 1s,
  1.9s (sent as 1), 604800s, 604801s, 1000 days minus 1s, 1000 days.
- **R5.** `urls().auth_url(bucket, name, ttl, disposition)` MUST take an opaque `BucketRef` with the matched ID and name of the same bucket, use the full object name as the prefix, obtain
  a token (R3, passing the disposition when given), and return the by-name object URL (R1) with the query
  `Authorization=<token>` and, when given, `b2ContentDisposition=<value>`, encoded as Go's `url.Values.Encode`
  does (form encoding, keys sorted: `Authorization` before `b2ContentDisposition`, space as `+`). A disposition
  containing CR or LF MUST be rejected with `InvalidConfig` before any request (recommendation; blazer does not
  check). Obtain the identity with `Bucket::bucket_ref` from create/list/get/update or
  `Client::allowed_bucket_ref` for a named allowed bucket. Issuing a token requires `shareFiles`. An unrestricted
  key ordinarily needs `listBuckets` to list/get or `writeBuckets` to update a known ID; create also lists first
  and needs both. A restricted key with a named allowed bucket needs no additional bucket lookup or capability
  for its reference; a reference can also be reused across clients. Delete responses are not bound. — Verify:
  `auth_url_includes_token_and_disposition`, `auth_url_rejects_crlf_disposition` and capture, permission, and
  delete-response tests in `tests/urls_identity.rs`.
- **R6.** The returned token and any URL embedding it MUST be wrapped in a redacting type: `Debug` and `Display`
  print a placeholder, and the raw value is available only through an explicit `expose()` method. — Verify:
  `download_token_canary_not_leaked` asserting substring count 0 in `{:?}`, `{}` and error output.
- **R7.** The docs and the type documentation MUST state that the authorization is prefix-scoped (for `auth_url`
  the whole object name is the prefix) and a bearer credential, not an exact-resource signed URL. — Verify:
  `rustdoc_mentions_prefix_scope_and_bearer` as a doc-grep check in CI.
- **R8.** A 401 `expired_auth_token` MUST refresh once, and a 401 `unauthorized` or 403 (for example a missing
  `shareFiles` capability) or a 400 for a rejected lifetime MUST surface as `ErrorKind::Api` with the server
  status and `b2_code` preserved, without retry (`foundation/errors-retries` R3; there is no `Unauthorized`
  variant). — Verify: `auth_token_refreshes_once_on_401` and `auth_token_missing_capability_unauthorized`.
- **R9.** The SDK MUST NOT put the account session token into a built URL; only the download authorization
  token may appear in a URL. — Verify: `built_urls_never_contain_session_token`.

## Design

`UrlClient` is a cheap view over `ClientInner`, like the other sub-clients. URL building is a pure function
over the session's validated download base and uses one shared percent-encoding helper from `core-types`
(path-segment escape with `+` to `%2B`). `DownloadToken` is a newtype over `String` with redacted
`Debug`/`Display` and an `expose()` accessor. Lifetime validation is a pure `validate_ttl(Duration) ->
Result<u64>` function covered by a table test (truncating `as_secs`). The `b2_get_download_authorization` call
goes through the standard authenticated JSON path with the single coalesced 401 refresh.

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

- Bucket identity: Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D3. A `BucketRef` is captured from a client bucket response or a named allowed bucket in the current session, without a lookup in `auth_url`. Custom transports and session stores are trusted. An unrestricted key without a bucket response cannot manufacture a reference.
- Dot-segment names: Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D2.

All resolved (see the intent for sources):

- Content disposition: CR/LF rejected, then sent in the request body and the URL query. (R3, R5)
- By-ID URL with token: not offered; by-ID URL is unauthenticated. (R2)
- Rejected-authorization error shape: `ErrorKind::Api`, no retry. (R8)

## Areas of concern

1. Prefix scoping is broader than callers expect: an `auth_url` for one object authorizes its siblings. Owner:
   Applied AI / security reviewer. Covered by R5 and R7.
2. A leaked token cannot be revoked before expiry; short lifetimes are the only mitigation. Owner: Applied AI.
   Covered by R4 and R6.
3. Form encoding (`+` for space) in the `b2ContentDisposition` query follows blazer and its live-verified
   example; if B2 treats `+` literally the disposition value would contain a plus. Owner: Applied AI. Covered
   by R5 (exact-string test pins the choice).
