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

## What it does
Provides a typed `BypassGovernance` option that, when passed, sets `bypassGovernance: true` on
`b2_delete_file_version` and `b2_update_file_retention`. It lets an authorized key delete a
governance-retained version or shorten or remove governance retention.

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

Sources: Go SDK usage guide, "Apply Object Lock and legal hold" and the delete-options table.

## Requirements

- **R1.** `BypassGovernance` MUST be an explicit option value; the default for every delete and retention
  call MUST be no bypass, and no builder, client or environment setting MAY enable it globally. — Verify:
  `bypass_defaults_off` and `no_client_level_bypass_api` (compile-fail test).
- **R2.** `files().delete_version(file_id, name, opts)` with the option MUST send
  `"bypassGovernance": true` in the `b2_delete_file_version` body and omit the field otherwise. — Verify:
  `delete_with_bypass_body_has_flag` and `delete_without_bypass_omits_flag`.
- **R3.** `files().update_retention(.., opts)` with the option MUST send `"bypassGovernance": true` in the
  `b2_update_file_retention` body, enabling governance shortening or clearing. — Verify:
  `update_retention_with_bypass_body_has_flag`.
- **R4.** A missing `bypassGovernance` capability, compliance retention or an active legal hold (B2 400 or
  403) MUST surface as a classified `Error` with `b2_code`, status and `request_id`, not retryable; the SDK
  MUST NOT retry without the flag or strip it. — Verify: `bypass_refused_for_compliance_error_classified`
  and `bypass_refused_for_legal_hold_error_classified` using mock fixtures.
- **R5.** The option type MUST NOT offer a way to name compliance or legal hold, and its rustdoc MUST state
  that both are not bypassable. — Verify: `doc_test_states_bypass_limits` (a doctest asserting the text) and
  a public-API snapshot test.
- **R6.** A nil-equivalent or duplicated option MUST NOT silently change meaning: passing the option twice
  is idempotent. — Verify: `duplicate_bypass_option_idempotent`.
- **R7.** Bypass requests MUST be logged at `debug` as the operation and file ID only, never with
  credentials. — Verify: `bypass_log_has_no_secrets` using a canary marker.
- **R8.** Token refresh on an expired token MUST apply to both calls through the shared request path. —
  Verify: `bypass_delete_refreshes_expired_token`.
- **R9.** The public futures MUST be `Send`. — Verify: `bypass_calls_futures_are_send`.

## Design (Rust, async)

`DeleteOptions` and the retention update share a small `BypassGovernance` marker; each request struct has
`bypass_governance: Option<bool>` serialized with `skip_serializing_if = "Option::is_none"`, so the field
is absent unless requested. Constructors default to `None`. No bypass state exists on `Client` or its
builder. The classifier in `foundation/errors-retries` maps the service refusal; this feature adds no new
error variants.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Opt-in per call, never default | R1, R2 |
| Compliance and legal hold not bypassable | R4, R5 |
| Async, v4, no new deps | R2, R9 |

## Open questions from the intent

- Typed option versus bool: resolved, a typed option value. (R1, R5)

## Areas of concern

1. A bypass flag on a bulk deletion loop could destroy retained data at scale; this feature ships no bulk
   helper. Owner: Applied AI. Covered by R1.
2. Misleading docs implying bypass overrides compliance. Owner: Applied AI / docs reviewer. Covered by R5.
