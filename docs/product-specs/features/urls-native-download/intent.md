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
bounds, or the credential handling wrong. The Go SDK offers `Bucket.AuthToken` and `Object.AuthURL`.

## Proposed outcome
`client.urls()` builds a native download URL for a bucket and name (and by file ID) and, through
`b2_get_download_authorization`, returns a temporary token or a complete URL with the token and an optional
content disposition. Lifetimes are validated locally. Returned values are wrapped as bearer credentials.

## Affected users and APIs
- Users sharing private files temporarily.
- `b2_get_download_authorization` and the download URL from the authorized session.
- Complements `files-download-content` and `files-download-by-id`, which use the session token instead.

## Constraints
- Lifetime 1 to 604,800 seconds. Zero is sent for the server to reject; negative, sub-second and 1000-day or
  longer lifetimes are rejected locally.
- The authorization is prefix-derived: it covers every file whose name starts with the prefix. It is not an
  exact-resource SigV4 URL.
- The token and the URL carrying it are bearer credentials: redacted in `Debug`, never logged.
- Names are percent-encoded per path segment.
- The download host comes from the validated session (`foundation/transport-auth`).
- Offline testable through the transport seam.

## Open questions
- Whether the content disposition parameter is restricted. Recommended: pass through a caller-supplied value
  after rejecting CR/LF. Resolved in the spec.
