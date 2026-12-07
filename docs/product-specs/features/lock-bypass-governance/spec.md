---
type: Spec
title: "Governance bypass on delete and retention removal"
description: "Numbered requirements and design for the opt-in governance bypass on delete and retention update."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/lock-bypass-governance/intent.md
---

# Spec: Governance bypass on delete and retention removal
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `lock.bypass_governance`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: governance requires explicit bypass, and bypass cannot delete a
version with compliance retention or legal hold. Both protected deletions returned HTTP 401
`access_denied`. The specific missing-capability path and wire-level retry assertions remain
offline coverage.
[Demo evidence](../../live-verification.md#object-lock-and-notifications).

## What it does
Provides a typed `BypassGovernance` marker that, when carried by `DeleteVersionOptions` or
`UpdateRetentionOptions`, sets `bypassGovernance: true` on `b2_delete_file_version` and
`b2_update_file_retention`. It lets an authorized key delete a governance-retained version or shorten or
remove governance retention.

## What it does not do
No bypass of compliance retention or of a legal hold (B2 refuses both and so does this feature, by
forwarding the refusal); no default-on or client-wide bypass; no capability preflight (B2 stays
authoritative); no bulk or prefix deletion helper; no implicit release of a legal hold; no retry policy
(that is `foundation/errors-retries`). The delete and retention operations themselves live in
`files-delete-version` and `lock-per-file-retention`.

## Limits & caveats
The key needs the `bypassGovernance` capability; without it B2 rejects the request even with the flag set.
A governance-retained version cannot be deleted without the flag. A version that is both governance-retained
and under legal hold still fails after bypass until the hold is turned off. Compliance retention fails
regardless. Bypass is destructive: use a documented policy and a test bucket.

Sources: Go SDK usage guide, "Apply Object Lock and legal hold" and the delete-options table; blazer
`b2/b2.go` (`BypassGovernance`), `b2/lock.go`, `docs/delete-options.md`.

## Requirements

- **R1.** `BypassGovernance` MUST be an explicit marker value held by `DeleteVersionOptions` and
  `UpdateRetentionOptions`; `Default::default()` of both MUST mean no bypass, and no builder, client or
  environment setting MAY enable it globally. — Verify: `bypass_defaults_off` and
  `no_client_level_bypass_api` (compile-fail test).
- **R2.** `files().delete_version(file_id, name, DeleteVersionOptions)` with the marker MUST send
  `"bypassGovernance": true` in the `b2_delete_file_version` body and MUST omit the field otherwise (blazer
  `omitempty`). — Verify: `delete_with_bypass_body_has_flag` and `delete_without_bypass_omits_flag`.
- **R3.** `files().update_retention(.., UpdateRetentionOptions)` with the marker MUST send
  `"bypassGovernance": true` in the `b2_update_file_retention` body, enabling governance shortening or
  clearing; without it the body carries `"bypassGovernance": false` (blazer always sends the field on this
  call). — Verify: `update_retention_with_bypass_body_has_flag` and `update_retention_without_bypass_sends_false`.
- **R4.** A missing `bypassGovernance` capability, compliance retention or an active legal hold (a non-2xx
  from B2) MUST surface as a classified `Error` with `b2_code`, status and `request_id`, not retryable for
  4xx; the SDK MUST NOT retry without the flag or strip it. — Verify:
  `bypass_refused_for_compliance_error_classified` and `bypass_refused_for_legal_hold_error_classified`
  using mock fixtures.
- **R5.** The marker type MUST NOT offer a way to name compliance or legal hold, and its rustdoc MUST state
  that both are not bypassable. — Verify: `doc_test_states_bypass_limits` (a doctest asserting the text) and
  a public-API snapshot test.
- **R6.** Setting the marker more than once on one options value is idempotent; there is no nil or
  partial option state in Rust, so a half-set bypass is unrepresentable. — Verify:
  `duplicate_bypass_option_idempotent`.
- **R7.** The SDK emits no log output for bypass requests; the explicit typed opt-in is the audit control, and the application owns audit logging. — Verify: `governance_audit_contract_is_explicit_and_has_no_logging_dependency` and the wire assertions for the explicit marker.
- **R8.** Token refresh on an expired token MUST apply to both calls through the shared request path. —
  Verify: `bypass_delete_refreshes_expired_token`.
- **R9.** The public futures MUST be `Send`. — Verify: `bypass_calls_futures_are_send`.

## Design (Rust, async)

`DeleteVersionOptions` and `UpdateRetentionOptions` each hold `bypass_governance: Option<BypassGovernance>`
(set through `with_bypass_governance(BypassGovernance)`); the request structs serialize it as follows:
delete uses `skip_serializing_if = "Option::is_none"` with `true` only when set, retention always writes the
boolean. Constructors default to no bypass. No bypass state exists on `Client` or its builder. The classifier
in `foundation/errors-retries` maps the service refusal; this feature adds no new error variants.

## Blazer parity (verified against /tmp/blazer-main)

- Verified: the wire field `bypassGovernance` on `b2_delete_file_version` (`omitempty`, so absent unless
  true; `b2/delete_bypass_wire_test.go`) and on `b2_update_file_retention` (never omitted; explicit `false`
  asserted in `b2/lock_wire_test.go`) (`internal/b2types/b2types.go`); the capability name
  `bypassGovernance` (`b2/b2.go` `BypassGovernance` doc); B2 rejects compliance bypass (same doc); a legal
  hold is separate and not bypassable (`docs/object-lock.md`).
- Rust uses a typed marker. The live demo exercised its opt-in behavior. For comparison, blazer takes a bare `bool` on `UpdateFileRetention`;
  Rust uses the typed marker on both calls.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Opt-in per call, never default | R1, R2, R3 |
| Compliance and legal hold not bypassable | R4, R5 |
| Async, v4, no new deps | R2, R9 |

## Open questions from the intent

- Audit logging: Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D4.

- Typed option versus bool: resolved, a typed marker in per-call options on both calls. (R1, R5)
- Wire form when unset: resolved, delete omits the field, retention sends `false`. (R2, R3)

## Areas of concern

1. A bypass flag on a bulk deletion loop could destroy retained data at scale; this feature ships no bulk
   helper. Owner: Applied AI. Covered by R1.
2. Misleading docs implying bypass overrides compliance. Owner: Applied AI / docs reviewer. Covered by R5.
