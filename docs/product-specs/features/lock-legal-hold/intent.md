---
type: Intent
title: "Per-file legal hold (Object Lock)"
description: "Turn a legal hold on or off for one file version with b2_update_file_legal_hold."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Per-file legal hold (Object Lock)
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

## Problem
A legal hold keeps a file version undeletable for as long as the hold is on, independent of any retention
period. Applications handling litigation or investigation holds need to flip it on and off on specific
versions. The Go SDK exposes `Object.UpdateFileLegalHold` with `LegalHoldOn`/`LegalHoldOff`; the Rust SDK
needs the same, with the hold kept clearly separate from retention.

## Proposed outcome
A `LegalHold` enum (`On`, `Off`, plus a catch-all) and a `files().update_legal_hold(file_id, name, hold)`
call over `b2_update_file_legal_hold` returning the hold B2 now reports.

## Affected users and APIs
- Callers implementing legal or compliance workflows.
- `b2_update_file_legal_hold` (`fileName`, `fileId`, `legalHold: "on" | "off"`).
- The `legalHold` field on file-info and listing responses (read side, in `core-types`).

## Constraints
- The bucket must have Object Lock enabled; the key needs the file legal-hold read/write capabilities.
- A legal hold is independent of retention and is not removable by governance bypass.
- Async (tokio + reqwest), Native API `/b2api/v4/`, no new dependencies.

## Open questions
- How to represent a file whose hold is not readable by the key (B2 reports the field as unauthorized).
  Recommended: a `LegalHoldState` with an explicit `Unauthorized` variant. Resolved in the spec.
