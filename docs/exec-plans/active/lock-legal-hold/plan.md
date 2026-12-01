---
type: Plan
title: "Per-file legal hold (Object Lock)"
description: "Files, order of work, risks and green condition for files().update_legal_hold and the legal-hold read states."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/lock-legal-hold/spec.md
---

# Plan: Per-file legal hold (Object Lock) (from intent.md and spec.md)
Wave: 3. Depends on: foundation (Wave 0); `files-metadata` and `files-list` (Wave 1, the read paths that decode `legalHold`).

## Files that change
- `src/object_lock.rs` — `update_legal_hold`, `UpdatedLegalHold`, `LegalHoldState`, request/response wire structs.
- `src/types/` (core-types) — `LegalHold` (`On`/`Off`/`Unknown(String)`).
- `src/client.rs` / `src/files/` — expose `files().update_legal_hold`; keep the existing raw file-info envelope and add typed accessors; add an optional boxed envelope on file versions.
- `tests/object_lock.rs` (or `tests/legal_hold.rs` if the file is already large) — the tests named below.
- `tests/fixtures/v4/` — synthetic schema-shaped `b2_update_file_legal_hold` response (bare string), unauthorized and null-value file-info fixtures, a 400 Object-Lock-disabled error.
- `.changes/unreleased/` — changie fragment.
- `../rust-sdk-demo/src/capabilities/lock_legal_hold.rs` — fill the stub.

## Order of work
1. Add `LegalHold` with exact `"on"`/`"off"` strings and an `Unknown(String)` read-only catch-all (R2).
2. Implement `files().update_legal_hold(file_id, file_name, LegalHold)` posting exactly `fileId`, `fileName`, `legalHold` to `/b2api/v4/b2_update_file_legal_hold` through the shared authorized helper (R1, R8).
3. Reject `Unknown` and an empty name with `ErrorKind::InvalidConfig`; `FileId` already rejects an empty ID (R2, R7).
4. Guarantee the body carries no retention fields or `bypassGovernance` (R5).
5. Parse the documented bare-string response into `UpdatedLegalHold` with `legal_hold: LegalHold` (R3).
6. Decode read-path `legalHold` into `LegalHoldState::{Known, Unset, Unauthorized}`; unauthorized never maps to on, off or unset (R4).
7. Confirm permanent 4xx refusals surface via the shared classifier; transient 408/429 and 5xx use shared retry policy (R6); assert the future is `Send` (R9).
8. Rustdoc: a held file cannot be deleted, and a hold is independent of retention and not bypassable.
9. Add the changie fragment and fill the demo stub (simulator tracks hold state per version).

## Risks
- Area of concern 1 (unauthorized conflated with off): `LegalHoldState` three-way split and its tests (R4).
- Area of concern 2 (held file cannot be deleted): rustdoc on the method; no bypass offered (R5).
- `lock-bypass-governance` relies on the hold not being bypassable; do not add any hold override here.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `update_legal_hold_request_body`, `legal_hold_wire_strings`, `legal_hold_unknown_roundtrip`, `legal_hold_unknown_rejected_without_request`, `update_legal_hold_response_parsing`, `update_legal_hold_response_envelope_shape`, `legal_hold_unauthorized_not_off`, `legal_hold_unset_from_null_value`, `legal_hold_body_has_no_retention_fields`, `legal_hold_object_lock_disabled_error`, `legal_hold_empty_identifiers_rejected`, `update_legal_hold_refreshes_expired_token`, `update_legal_hold_future_is_send`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/lock_legal_hold.rs` filled; `cargo run` (simulator) reports `lock-legal-hold` PASS (not PENDING).
If not green after 3 attempts: file issue "lock-legal-hold: <blocker>", mark the stub Skipped with the link, continue.

## Simulator support (overrides the demo clause above)

The B2 endpoint(s) this capability uses return `501 unsupported_operation` in the in-crate simulator
(`client-simulator`), so a simulator-backed demo `PASS` is **not reachable**. The green condition for this
capability is therefore satisfied by the **unit tests above (MockTransport scripts the responses) + `make
verify`**. The demo stub `../rust-sdk-demo/src/capabilities/<mod>.rs` is implemented but returns
`Skipped("simulator does not implement this endpoint — covered by unit tests; run live to exercise end to end")`,
**not** `PASS` and **not** `PENDING`. A live (`B2_DEMO_MODE=live`) run exercises it end to end.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/lock_legal_hold.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("lock-legal-hold")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `lock-legal-hold` with
**every** subcheck `PASS` (not a single stub flip). For a simulator-unsupported capability (see its
Simulator-support note), the subchecks run in the gated live pass and the `MockTransport` unit tests
remain the offline gate.
