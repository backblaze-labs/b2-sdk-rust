---
type: Intent
title: "Client construction and authorization"
description: "The Client, authorize, session reuse and refresh, persistence, transport, User-Agent and host validation."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Client construction and authorization
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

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
  `absoluteMinimumPartSize`) and `allowed`.

## Constraints
- Credentials (`B2_APPLICATION_KEY_ID`, `B2_APPLICATION_KEY`) are never logged, `Debug`-printed, or placed
  in errors. The SDK does not read env vars itself; the caller passes them in.
- Unit-testable offline, with no live account, through an injected transport.
- `Client` is `Clone + Send + Sync + 'static` and concrete (no type parameters); clone is cheap.
- Adopted endpoints must be HTTPS on `*.backblazeb2.com`; redirects are not followed (anti-SSRF).
- Defaults follow the Core SDKs page §9 (timeouts: none on the whole call; the caller sets a deadline).

## Open questions
- Session persistence format and location for the file store (JSON; a documented path). Carried into the spec.
- Whether a host-allowlist override (for the local simulator) is a `danger_`-prefixed builder method or a
  cargo feature. Recommended: a `danger_`-prefixed builder method, resolved in the spec.
