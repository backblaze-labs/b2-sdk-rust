---
type: Intent
title: "Application keys: create, list, delete"
description: "Create, list and delete B2 application keys; the secret is returned only on creation; lifetime is validated locally."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Application keys: create, list, delete
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
Applications and automation provision scoped credentials (a read-only key for one prefix, a short-lived key
for a job) and must later enumerate and revoke them. B2 returns the key secret exactly once, at creation,
and rejects bad lifetimes with a server error after a round trip. Without SDK support each caller
hand-builds `b2_create_key`, mishandles the one-time secret, and gets the lifetime bounds and pagination
wrong. The Go SDK exposes `Client.CreateKey`, `Client.ListKeys` and `Key.Delete`; the Rust SDK needs the
equivalent.

## Proposed outcome
`client.keys()` offers `create`, `list` and `delete`. `create` takes a name, capabilities, an optional
bucket scope, an optional name prefix and an optional lifetime, and returns the key including its secret.
`list` pages through key metadata (never the secret). `delete` revokes a key by ID. A lifetime outside the
documented bounds is rejected locally before any request is sent.

## Affected users and APIs
- Operators and automation that provision or rotate credentials.
- `b2_create_key`, `b2_list_keys`, `b2_delete_key`. List and delete use `/b2api/v4/`; create uses `/b2api/v3/`
  for an account-wide or single-bucket key and `/b2api/v4/` only for a multi-bucket key (blazer
  `base/base.go` `CreateKey` / `CreateKeyMultiBucket`; a v4-minted key cannot authorize against v3).
- Multi-bucket scoping is the sibling `keys-multi-bucket`; the authorized session is `foundation/transport-auth`.

## Constraints
- The secret is returned only on creation, is never logged or `Debug`-printed, and is not recoverable later.
- Lifetime is zero (no expiry) or at least one second and less than 1000 days; anything else fails locally
  (blazer `base.validDurationSeconds`, error `base.ErrInvalidDuration`).
- Listing is paginated with the `startApplicationKeyId` cursor; callers must not lose the final batch
  (blazer `Client.ListKeys` returns the last keys together with `io.EOF`).
- Unit-testable offline through the injected transport.

## Open questions
- Lifetime type: `Option<Duration>` with `None` meaning no expiry, versus a dedicated enum. Resolved in the spec:
  `Option<Duration>`; `Some(Duration::ZERO)` is also no expiry.
- Whether `list` is a lazy `Stream` or returns explicit pages. Resolved in the spec: lazy `Stream`.
- Whether a name prefix needs a bucket scope. Resolved in the spec: yes, rejected locally without one.
