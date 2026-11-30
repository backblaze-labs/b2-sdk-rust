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
SDK expresses this as the `b2.BypassGovernance()` `DeleteOption` on `Object.Delete` and a plain `bool`
argument on `UpdateFileRetention` (blazer `b2/b2.go`, `b2/lock.go`). Without it in Rust a caller cannot lawfully clean up governance-retained data, and a
bypass that is implicit would be a dangerous default.

## Proposed outcome
An explicit, opt-in `BypassGovernance` marker carried by `DeleteVersionOptions` (for
`files().delete_version`) and `UpdateRetentionOptions` (for `files().update_retention`), which sends
`bypassGovernance: true`, never defaults on, and never claims to override compliance retention or a legal
hold.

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
All resolved; each is restated as a decision in the spec.
- Bool parameter or typed option. Resolved: a typed `BypassGovernance` marker held in a per-call options
  struct for both calls. Blazer uses a typed `DeleteOption` for delete (`b2/b2.go` `BypassGovernance`) but a
  bare `bool` for `UpdateFileRetention`; the typed form on retention is a Rust recommendation (blazer
  silent), chosen so call sites are self-describing and a bypass cannot be passed by accident.
- Wire form when not requested. Resolved: `b2_delete_file_version` omits `bypassGovernance`;
  `b2_update_file_retention` always sends it (`false` by default), matching blazer
  (`internal/b2types/b2types.go`).
