---
type: reference
title: "Tech debt and deferrals"
description: "Known deferrals, confirm-before-release items, and follow-ups for the B2 Rust SDK build."
status: active
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Tech debt and deferrals

What is deliberately not done yet, and what to revisit. Add a line when a review or a run teaches something.

## Live verification follow-ups

The [live verification record](../product-specs/live-verification.md) confirms default-retention clear
(#49), SSE-C re-key with a destination ID (#50), and the tested compliance and legal-hold refusals
(#51). The remaining unverified cases are listed alongside the observed behaviors.

- Align the hide simulator, runtime rustdoc and demo with B2's consecutive-hide refusal. The
  [hide backfill](../product-specs/live-verification.md#hide-backfill) establishes HTTP 400
  `already_hidden`. The SDK already surfaces that service response.

## Docs written after the API exists

- `docs/guides/*` — usage guides need real types and signatures; stubs link to the specs for now.
- `docs/upgrading.md` — populated at the first release.

## Harness follow-ups

- `docs/review-lessons.md` is a placeholder; add frontmatter and fill it as reviews accumulate.
- The structure/frontmatter CI lint (`scripts/docs-lint.sh`) runs warn-only; wire it into CI once the docs
  settle.
