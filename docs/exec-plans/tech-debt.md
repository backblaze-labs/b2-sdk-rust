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

## Deferred capabilities (specs and plans exist; not built in the first wave)

- `client-sync` — one-way local-directory push. Spec and plan written; excluded from the autonomous build.
- `large-compose-mixed` — compose from uploaded + server-side-copied parts. Spec and plan written; excluded.

## Confirm live before release (built to the spec's recommendation; verify against a live bucket)

- `bucket-default-lock`: the default-retention clear form `{"mode": null}` is a recommendation (blazer's
  `Retention` type cannot express a clear). Confirm against a live bucket before release.
- `enc-sse-c`: the SSE-C re-key path on copy carries one `#[ignore]` live test; run it once against a live
  account before release.
- `files-delete-version` / `lock-*`: the compliance- and legal-hold refusal codes are unverified live
  (blazer's test policy cannot create compliance data); they use scripted fixtures. Verify live before release.

## Module map to finalize as the code lands

`ARCHITECTURE.md` lists the intended modules; a few are a file-or-directory decision made during
implementation: `src/retry.rs` or `src/retry/`, `src/buckets.rs` or `src/buckets/`. New modules the table
flags — `src/codec.rs`, `src/urls.rs`, `src/progress.rs`, `src/sync/` — are introduced by their feature's
plan. Update `ARCHITECTURE.md` as each lands.

## Docs written after the API exists

- `docs/guides/*` — usage guides need real types and signatures; stubs link to the specs for now.
- `docs/upgrading.md` — populated at the first release.

## Harness follow-ups

- `docs/review-lessons.md` is a placeholder; add frontmatter and fill it as reviews accumulate.
- The structure/frontmatter CI lint (`scripts/docs-lint.sh`) runs warn-only; wire it into CI once the docs
  settle.
