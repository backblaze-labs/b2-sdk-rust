---
type: Intent
title: "Persist authorization across restarts"
description: "Reuse an authorized B2 session across process restarts through a file-backed session store."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Persist authorization across restarts
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Every process start calls `b2_authorize_account`. For short-lived programs (CLIs, cron jobs, serverless
workers) that is an extra round trip per run and adds load on the authorize endpoint. The Go SDK solves this
with `AccountInfoFile` (`b2.WithAccountInfo`), which stores the token and endpoints on disk. The session-store
mechanism (trait, in-memory default, file implementation) is defined in `foundation/transport-auth`; users
need the documented, tested capability built on it.

## Proposed outcome
A user supplies a file path and gets a `Client` that reuses a cached session when one is present and valid,
and authorizes fresh when it is not. The file never contains the application key. Corruption or tampering
degrades to a normal authorize, never to a crash or a stuck client.

## Affected users and APIs
- Short-lived and frequently restarted programs using the SDK.
- `ClientOptions` session-store option and the file-backed store type; `b2_authorize_account`.
- `foundation/transport-auth` (the store trait and refresh gate this feature relies on).

## Constraints
- The file stores the token, `apiUrl`, `downloadUrl` and part sizes only; never the application key or key ID secret.
- Missing, corrupt, oversized or incomplete data triggers a fresh authorize; real I/O errors are observable.
- Atomic replacement on write; private permissions (0600 file, 0700 directory) on POSIX. Windows mode bits do not
  establish a private ACL; the docs say so.
- Cached endpoints pass the same host validation as freshly authorized ones before any token is sent.
- Safe under concurrent clients sharing one path (no torn reads).

## Open questions
- Default path helper (a documented `dirs`-style config location) versus caller-supplied path only. Recommended:
  caller supplies the path, as in Blazer.
- Whether to bind the cache to the key ID so a different key never adopts another account's session. Recommended:
  yes, store the (non-secret) key ID and compare.
