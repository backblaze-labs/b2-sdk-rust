---
type: Plan
title: "Governance bypass on delete and retention removal"
description: "Files, order of work, risks and green condition for the opt-in BypassGovernance marker on delete_version and update_retention."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/lock-bypass-governance/spec.md
---

# Plan: Governance bypass on delete and retention removal (from intent.md and spec.md)
Audit logging: Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D4; the application owns audit logging and the SDK emits no log output.

Wave: 3. Depends on: foundation (Wave 0), `lock-per-file-retention` and `files-delete-version` (both Wave 3, build them first).

This feature changes two existing signatures: `files().update_retention` (from `lock-per-file-retention`) and `files().delete_version` (from `files-delete-version`) each take a per-call options argument (`UpdateRetentionOptions`, `DeleteVersionOptions`). Update every caller, test and demo stub of both in this change.

## Files that change
- `src/object_lock.rs` — `BypassGovernance` marker, `UpdateRetentionOptions::with_bypass_governance`, retention body always writing the boolean.
- `src/files/` (delete-version module) — `DeleteVersionOptions::with_bypass_governance`; delete body omits the field unless set (`skip_serializing_if = "Option::is_none"`).
- `src/lib.rs` — re-export the marker and options types.
- `tests/bypass_governance.rs` — tests below; `tests/compile_fail/` (or the repo's trybuild location) for the no-client-level-bypass case.
- `tests/fixtures/v4/` — 400 fixtures for compliance-refused and legal-hold-refused bypass.
- Existing tests and `../rust-sdk-demo` call sites of `delete_version` / `update_retention` — update to the new options argument.
- `.changes/unreleased/` — changie fragment.
- `../rust-sdk-demo/src/capabilities/lock_bypass_governance.rs` — fill the stub.

## Order of work
1. Define `BypassGovernance` and add `Option<BypassGovernance>` to `DeleteVersionOptions` and `UpdateRetentionOptions`; both `Default` to no bypass; no setting on `Client` or its builder (R1).
2. Change `delete_version(file_id, name, DeleteVersionOptions)` and `update_retention(.., UpdateRetentionOptions)` signatures; migrate all in-repo callers and the existing tests of both features (R1).
3. Delete body: `"bypassGovernance": true` only when set, field absent otherwise (R2).
4. Retention body: `true` when set, `false` otherwise (R3).
5. Verify B2 refusals (missing capability, compliance, active legal hold) go through the shared classifier; never retry without the flag or strip it (R4).
6. Rustdoc on the marker states compliance and legal hold are not bypassable; add the doctest and public-API snapshot; the marker exposes no way to name either (R5).
7. Idempotent repeated `with_bypass_governance` (R6).
8. Document that the typed per-call opt-in is the audit control, that the SDK emits no logs, and that applications own audit logging (R7, D4).
9. Expired-token refresh on both calls, `Send` futures (R8, R9).
10. Add the changie fragment and fill the demo stub (simulator refuses bypass on compliance and on held versions).

- **Simulator endpoint work:** Enforce governance retention when deleting a version or shortening/clearing retention; honor explicit `bypassGovernance` only for governance. Active compliance retention and legal hold must continue to block deletion regardless of that flag. Return a documented service error and leave protected state unchanged; do not claim account capability enforcement where the simulator does not model it.
- Add failing tests for omission versus explicit bypass, allowed governance operations and rejected compliance/legal-hold operations with state inspection; enable simulator demo checks with isolated in-memory versions. Sources: [update retention](https://www.backblaze.com/apidocs/b2-update-file-retention), [delete version](https://www.backblaze.com/apidocs/b2-delete-file-version), and R1–R9.

## Risks
- Area of concern 1 (bulk deletion with a bypass flag destroys data at scale): ship no bulk helper; default off, no client-level switch (R1).
- Area of concern 2 (docs imply bypass overrides compliance): doctest and snapshot of the rustdoc text (R5).
- Signature change breaks the two earlier features' tests; run their suites in full, not only the new tests.

## Done — green condition (ALL hold before the next feature)
- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `bypass_defaults_off`, `no_client_level_bypass_api` (compile-fail), `delete_with_bypass_body_has_flag`, `delete_without_bypass_omits_flag`, `update_retention_with_bypass_body_has_flag`, `update_retention_without_bypass_sends_false`, `bypass_refused_for_compliance_error_classified`, `bypass_refused_for_legal_hold_error_classified`, `doc_test_states_bypass_limits`, `duplicate_bypass_option_idempotent`, `governance_audit_contract_is_explicit_and_has_no_logging_dependency`, `bypass_delete_refreshes_expired_token`, `bypass_calls_futures_are_send`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/lock_bypass_governance.rs` filled; `cargo run` (simulator) reports `lock-bypass-governance` PASS (not PENDING).

## If the green condition fails

If not green after 3 attempts: file issue "lock-bypass-governance: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/lock_bypass_governance.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("lock-bypass-governance")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `lock-bypass-governance` with
**every** subcheck `PASS` (not a single stub flip). The existing `MockTransport` unit tests remain required alongside this simulator-backed demo.
