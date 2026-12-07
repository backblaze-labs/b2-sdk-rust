---
type: Intent
title: "Native download URLs and download authorizations"
description: "Build native B2 download URLs and obtain temporary prefix-scoped download authorizations for sharing private files."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Native download URLs and download authorizations
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Applications need to hand a browser or another service a link to a private file without sharing an
application key. B2 provides a native download URL form and `b2_get_download_authorization`, which returns a
token valid for a prefix and a bounded lifetime. Callers get the URL shape, the encoding, the lifetime
bounds, or the credential handling wrong. The Go SDK offers `Bucket.AuthToken` and `Object.AuthURL` (blazer
`b2/b2.go`, wire in `base/base.go` `GetDownloadAuthorization`).

## Proposed outcome
`client.urls()` builds a native download URL for a bucket and name (and, without a token, by file ID) and,
through `b2_get_download_authorization`, returns a temporary token or a complete URL with the token and an
optional content disposition. Lifetimes are validated locally. Returned values are wrapped as bearer
credentials.

## Affected users and APIs
- Users sharing private files temporarily.
- `b2_get_download_authorization` (request fields `bucketId`, `fileNamePrefix`, `validDurationInSeconds`,
  optional `b2ContentDisposition`; response `authorizationToken`) and the download URL from the authorized
  session.
- Complements `files-download-content` and `files-download-by-id`, which use the session token instead.

## Constraints
- Lifetime 1 to 604,800 seconds. The lifetime argument is a `std::time::Duration`, so a negative value is not
  representable. Zero is sent for the server to reject; a positive sub-second duration and 1000 days or more are
  rejected locally; fractional durations truncate to whole seconds (blazer `base/base.go`
  `validDurationSeconds`).
- The authorization is prefix-derived: `auth_url` uses the full object name as the prefix, so it covers every
  file whose name starts with that name. It is not an exact-resource SigV4 URL.
- The token and the URL carrying it are bearer credentials: redacted in `Debug`, never logged.
- Names are percent-encoded per path segment (blazer `b2/b2.go` `Object.URL`).
- The download host comes from the validated session (`foundation/transport-auth`).
- Offline testable through the transport seam.

## Open questions
All resolved:

- **Is the content disposition restricted?** Decision: pass a caller-supplied value through after rejecting
  CR and LF, and send it both in the `b2_get_download_authorization` request body (`b2ContentDisposition`) and
  as the `b2ContentDisposition` query parameter of the returned URL. Requirement: spec R3, R5. Source: blazer
  `Object.AuthURL` sends the value on both and does no CR/LF check; the CR/LF rejection is a recommendation
  covered by local validation. The [live demo](../../live-verification.md#files-and-native-urls)
  separately confirmed B2 accepts a quoted filename and rejects the unquoted form.
- **Does a by-ID URL carry a token?** Decision: no. `download_url_by_id` returns the unauthenticated native URL
  only; `auth_url` is by name. Requirement: spec R2, R5. Source: blazer builds a token URL only by name
  (`AuthURL`); embedding a token in a by-ID URL is not in blazer, so it is not offered.
- **What are the typed errors for a rejected authorization?** Decision: `ErrorKind::Api`, status and `b2_code`
  preserved (`unauthorized`, `bad_request` for a rejected lifetime), no retry. Requirement: spec R8. Source:
  `foundation/errors-retries` R1-R3 (no dedicated variant).
