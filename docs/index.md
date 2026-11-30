# B2 SDK for Rust — contributor docs

Read [AGENTS.md](../AGENTS.md) first: commands, conventions and the rules that must hold. The files here
hold the detail behind those rules, and the feature specs the implementation builds against.

The SDK mirrors the Go SDK ([`blazer`](https://github.com/Backblaze/blazer)) surface on the B2 Native API
`/b2api/v4/`, implemented in async Rust. See [ARCHITECTURE.md](../ARCHITECTURE.md) for the module layering.

| File | Read it when |
| --- | --- |
| [../ARCHITECTURE.md](../ARCHITECTURE.md) | You need the module responsibilities and dependency rules. |
| [product-specs/README.md](product-specs/README.md) | You start a feature: the layout, the 34-capability list, and the spec template. |
| [product-specs/foundation/transport-auth/](product-specs/foundation/transport-auth/) | Worked example of the intent + spec shape. |

## Feature specs

Each capability has an intent and a spec under `product-specs/features/<slug>/`; the three shared modules
are under `product-specs/foundation/<slug>/`. The index is in
[product-specs/README.md](product-specs/README.md).

## Exec plans

Build plans (`exec-plans/active/<slug>/plan.md`) are written in a later PR, after the specs here are
reviewed and merged.
