---
type: Intent
title: "Governance bypass on delete and retention removal"
description: "Request a governance-retention bypass when deleting a file version or removing governance retention."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Governance bypass on delete and retention removal
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
A file under governance retention cannot be deleted, and its retention cannot be shortened or removed,
unless the caller explicitly asks for a bypass and its key holds the `bypassGovernance` capability. The Go
SDK expresses this as `b2.BypassGovernance()` on `Object.Delete` and a bypass argument on
`UpdateFileRetention`. Without it in Rust a caller cannot lawfully clean up governance-retained data, and a
bypass that is implicit would be a dangerous default.

## Proposed outcome
An explicit, opt-in `BypassGovernance` option accepted by `files().delete_version` and
`files().update_retention`, which sends `bypassGovernance: true`, never defaults on, and never claims to
override compliance retention or a legal hold.

## Affected users and APIs
- Callers that clean up or shorten governance-retained data under a documented policy.
- `b2_delete_file_version` and `b2_update_file_retention`, both with `bypassGovernance`.
- The key capability `bypassGovernance`.

## Constraints
- Bypass is opt-in per call and off by default; there is no client-level or builder-level default.
- Compliance retention and legal hold cannot be bypassed; B2 enforces this and the SDK must not imply
  otherwise.
- Async (tokio + reqwest), Native API `/b2api/v4/`, no new dependencies.

## Open questions
- Whether the option is a bool parameter or a typed `DeleteOption`. Recommended: a typed option value,
  as the Go SDK, so call sites are self-describing. Resolved in the spec.
