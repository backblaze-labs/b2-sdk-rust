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
- The `legalHold` field on file-info and listing responses (read side, in `core-types`): on the wire an
  envelope `{ "isClientAuthorizedToRead": bool, "value": "on" | "off" | null }`.

## Constraints
- The bucket must have Object Lock enabled; the key needs the file legal-hold read/write capabilities.
- A legal hold is independent of retention and is not removable by governance bypass.
- Async (tokio + reqwest), Native API `/b2api/v4/`, no new dependencies.

## Open questions
All resolved; each is restated as a decision in the spec.
- Representation of a hold the key cannot read. Resolved: `LegalHoldState::{ Known(LegalHold), Unset,
  Unauthorized }`, driven by the `isClientAuthorizedToRead` envelope (`internal/b2types/b2types.go`
  `LegalHoldResponse`). Blazer collapses unauthorized and unset to an empty string (`base/base.go`
  `fileLockFromResponse`); the explicit variants are a Rust recommendation (blazer silent, unverified live).
- Writing an unrecognized hold value. Resolved: rejected locally; only `on` and `off` are sendable (blazer
  `b2/lock.go` `LegalHold.validate`).
- Return value. Resolved: `UpdatedLegalHold` from the response (blazer discards it; recommendation).
