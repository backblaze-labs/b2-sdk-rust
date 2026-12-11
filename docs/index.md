---
type: index
title: "B2 Rust SDK contributor docs"
description: "Read AGENTS.md first: commands, conventions and the rules. The files here hold the detail, the feature specs and the build plans."
status: active
owner: ["@ffumero2003", "@goanpeca", "@sophiecarreras"]
stale_after: 2027-05-30T00:00:00Z
---

# B2 Rust SDK contributor docs

Read [AGENTS.md](../AGENTS.md) first: commands, conventions and the rules that must hold. The SDK mirrors
the Go SDK ([`blazer`](https://github.com/Backblaze/blazer)) surface on the B2 Native API `/b2api/v4/`,
implemented in async Rust. See [ARCHITECTURE.md](../ARCHITECTURE.md) for the module layering.

To implement the SDK, start at the master build plan:
[exec-plans/active/rust-sdk-build/plan.md](exec-plans/active/rust-sdk-build/plan.md).

| File | Read it when |
| --- | --- |
| [../ARCHITECTURE.md](../ARCHITECTURE.md) | You need the module responsibilities and dependency rules. |
| [b2-contracts.md](b2-contracts.md) | You touch any B2 call, encryption, file info, bucket settings, downloads, retries or large files. The B2 behavior facts, each with its source and a pinning test. |
| [product-specs/README.md](product-specs/README.md) | You start a feature: the layout, the 34-capability list, and the spec template. |
| [product-specs/foundation/transport-auth/](product-specs/foundation/transport-auth/) | A worked example of the intent + spec shape. |
| [public-api-conventions.md](public-api-conventions.md) | You change public names, bucket argument types, builders, errors, or progress callbacks (0.2.0). |
| [testing.md](testing.md) | You write or run tests. Test levels and what each proves. |
| [testing-standard.md](testing-standard.md) | You write or review tests. The TDD loop and the evidence a PR carries. |
| [design-docs/index.md](design-docs/index.md) | You review credential flows, encryption or host validation. Recorded decisions and threat models. |
| [writing-style.md](writing-style.md) | You write or edit documentation or rustdoc. |
| [review-process.md](review-process.md) | Review layers, risk tiers, metrics. [review-lessons.md](review-lessons.md) holds recurring findings. |
| [guides/](guides/) | How to use a built capability (errors/retries, keys, large uploads, …). Written as each capability lands. |
| [upgrading.md](upgrading.md) | You upgrade across a release and a call starts failing. Populated at the first release. |

## Feature specs

Each capability has an intent and a spec under `product-specs/features/<slug>/`; the three shared modules
are under `product-specs/foundation/<slug>/`. The full index and the 34-capability coverage table are in
[product-specs/README.md](product-specs/README.md). See the
[live verification record](product-specs/live-verification.md) for observed behavior and coverage limits.

## Build plans

- [exec-plans/active/rust-sdk-build/plan.md](exec-plans/active/rust-sdk-build/plan.md) — the master plan:
  the goal, the waves, and the loop an autonomous build follows.
- `exec-plans/active/<slug>/plan.md` — one plan per feature, with its green condition.
- `exec-plans/completed/<slug>/plan.md` — plans whose work has merged.
- [exec-plans/tech-debt.md](exec-plans/tech-debt.md) — known deferrals and follow-ups.
