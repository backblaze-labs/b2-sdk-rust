---
type: Intent
title: "Transport and authorization (foundation)"
description: "The Client, authorize, session reuse and refresh, the transport seam, User-Agent and host validation. Foundation every capability depends on."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Transport and authorization (foundation)
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

Foundation module, not one of the 34 capabilities: every feature depends on it. The user-facing
session-reuse capability (`client.auth_persistence`) is specified in
`features/client-auth-persistence/` and builds on the session store defined here.

## Problem
Every B2 operation needs an authorized session: a token and the API, download and upload endpoints that
`b2_authorize_account` returns. Without a client type that authorizes once, caches the session, shares it
across clones and refreshes it on expiry, each feature would re-implement login and token handling and
get the 401 and concurrency edges wrong. The Go SDK solves this with `b2.NewClient` (which authorizes on
construction) and an internal account-info store; the Rust SDK needs the equivalent foundation before any
feature is written.

## Proposed outcome
A concrete, cheaply-cloneable `Client` that authorizes on construction, caches an `AuthSession` shared
across clones, refreshes it at most once per operation on an expired-token 401 (coalescing concurrent
refreshes), and exposes the domain sub-clients (`buckets()`, `keys()`, `files()`). Construction is
configurable with a User-Agent suffix, a custom transport, an API base, and a session store (in-memory by
default, with a file-backed option). All adopted B2 endpoints are validated as HTTPS on an allowlisted
host before any token is sent to them.

## Affected users and APIs
- Every user of the SDK: this is the entry point.
- Every feature module: they receive a `Client` and an authorized session.
- `b2_authorize_account`; the `apiInfo.storageApi` block (`apiUrl`, `downloadUrl`, `recommendedPartSize`,
  `absoluteMinimumPartSize`, `allowed`), verified against blazer `internal/b2types/b2types.go`.

## Constraints
- Credentials (`B2_APPLICATION_KEY_ID`, `B2_APPLICATION_KEY`) are never logged, `Debug`-printed, or placed
  in errors. The SDK does not read env vars itself; the caller passes them in.
- Unit-testable offline, with no live account, through an injected transport.
- `Client` is `Clone + Send + Sync + 'static` and concrete (no type parameters); clone is cheap.
- Adopted endpoints must be HTTPS on `*.backblazeb2.com`; redirects are not followed (anti-SSRF).
- Defaults follow the Core SDKs page §9 (timeouts: none on the whole call; the caller sets a deadline).

## Open questions
- Session persistence format and location for the file store. Resolved: JSON, caller supplies the path,
  1 MiB cap, never the key (blazer `b2/accountinfo.go`); spec R8.
- Whether a host-allowlist override (for the local simulator) is a `danger_`-prefixed builder method or a
  cargo feature. Resolved: a `danger_`-prefixed builder method (blazer analogue: `InsecureAPIBase`,
  `b2/b2.go`); the host allowlist itself is a recommendation, blazer silent, unverified live; spec R6.
