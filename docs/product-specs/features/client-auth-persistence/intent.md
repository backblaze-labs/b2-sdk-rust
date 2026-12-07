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
- The file stores the application key ID, account ID, token, `apiUrl`, `downloadUrl`, `s3ApiUrl`, part sizes and the
  allowed buckets/prefix/capabilities only; never the application key secret (blazer `b2/accountinfo.go`
  `AccountInfo` doc, `base/base.go` `AuthData`).
- Missing, corrupt, oversized (over 1 MiB) or incomplete data triggers a fresh authorize; real I/O errors,
  including a loose-permission file or parent directory, are returned, not swallowed (blazer
  `b2/accountinfo.go` `AuthData`, `b2/backend.go` `authorizeAccount`).
- Atomic replacement on write; private permissions (0600 file, 0700 directory) on POSIX. Windows mode bits do not
  establish a private ACL; the docs say so.
- Cached endpoints pass the same endpoint validation as freshly authorized ones before any token is sent
  (blazer applies its scheme check to restored sessions; the host allowlist is a recommendation, blazer silent, unverified live).
- Safe under concurrent clients sharing one path (no torn reads).

## Open questions
All resolved (decision, then source):
- Default path helper versus caller-supplied path: caller supplies the path; no default location. Source: blazer
  `b2/accountinfo.go` `NewAccountInfoFile(path)`, whose docs only suggest `os.UserConfigDir()`.
- Bind the cache to the key ID: yes, and this is blazer behavior, not an addition: a cached session is adopted only
  when its `ApplicationKeyID` equals the supplied key ID (`b2/backend.go` `usableCachedAuthData`; test
  `TestAccountInfoDoesNotReuseAnotherKeyID`).
- File size cap: 1 MiB, matching blazer (`maxAccountInfoFileBytes = 1 << 20`) and `foundation/transport-auth` R8.
  A tighter 64 KiB cap was considered and rejected because it would contradict that foundation requirement.
