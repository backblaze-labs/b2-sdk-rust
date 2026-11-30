# B2 SDK for Rust — contributor docs

Read [AGENTS.md](../AGENTS.md) first: commands, conventions and the rules that must hold. The files here
hold the detail behind those rules, and the feature specs the implementation builds against.

The SDK mirrors the Go SDK ([`blazer`](https://github.com/Backblaze/blazer)) surface on the B2 Native API
`/b2api/v4/`, implemented in async Rust. See [ARCHITECTURE.md](../ARCHITECTURE.md) for the module layering.

| File | Read it when |
| --- | --- |
| [../ARCHITECTURE.md](../ARCHITECTURE.md) | You need the module responsibilities and dependency rules. |
| [product-specs/README.md](product-specs/README.md) | You start a feature: the intent → spec → plan flow and the full feature list. |
| [product-specs/client-auth/](product-specs/client-auth/) | Worked example of all three artifacts (intent, spec, plan). |

## Feature specs

Each feature has an intent and a spec under `product-specs/<slug>/`, and a plan under
`exec-plans/active/<slug>/`. The index of features is in
[product-specs/README.md](product-specs/README.md).

## Exec plans

- `exec-plans/active/<slug>/plan.md` — plans in progress.
- `exec-plans/completed/<slug>/plan.md` — plans whose work has merged.
