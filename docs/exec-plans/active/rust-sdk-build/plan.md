---
type: Plan
title: "Build the B2 Rust SDK (master plan)"
description: "The goal, wave order and loop rules a long-running agent follows to implement the whole SDK from the per-feature plans."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/README.md
---

# Plan: Build the B2 Rust SDK (master)

This is the top-level plan for an autonomous, long-running build. It carries the **goal** the agent runs
toward, the **wave order**, and the **loop rule**. Each feature has its own `docs/exec-plans/active/<slug>/plan.md`
with the concrete steps and its own green condition; this plan sequences them.

## Goal

Implement every per-feature plan under `docs/exec-plans/active/` in wave order until **all three** hold:

1. `make verify` is green on the whole crate (fmt check, `clippy -D warnings`, tests, docs, review-tooling tests).
2. The simulator-backed demo (`../rust-sdk-demo`, run with `cargo run`) reports **every capability `PASS`** (see "Simulator support" below for what each one needs) — **none left `Skipped` or `PENDING`**.
3. Every feature's requirements are covered by a test that **fails when the feature's code is reverted** (the `— Verify:` method named in each spec).

When those three are true, the SDK's first version is done. **Never publish and never merge** — `cargo publish` is hook-gated and releases follow `RELEASE.md`; a human reviews and merges each PR.

## The loop (how a long-running agent proceeds)

```
for each wave, in order:
  for each feature in the wave:
    read docs/product-specs/<features|foundation>/<slug>/{intent,spec}.md
    read docs/exec-plans/active/<slug>/plan.md
    implement it, following the plan's Order of work
    run the feature's green condition (see its plan's "Done" section)
    if green: commit "feat(<area>): <slug>", move to the next feature
    if not green after 3 focused attempts:
        file a GitHub issue "<slug>: <blocker>" with the failing output
        mark the demo stub Skipped with the issue link
        move to the next feature (do not block the run)
  at the end of each wave: run `make verify` and the demo; open ONE PR for the wave
continue until the Goal's three conditions all hold
```

A feature is **green** only when its own plan's Done section is satisfied — never on "it compiles" alone.

## Branch and PR model (never wait on a human)

Work on a **single branch** for the whole build (e.g. `build/rust-sdk`), committing per feature. Open a
pull request for review as each wave completes, but **never wait for a review, an approval, or a merge to
proceed** — keep committing the next wave to the same branch. Merging is a separate human step that does
not gate the build; a human reviews and merges when ready, and the autonomous run does not stop for it.
The only hard stops are the Goal being reached, or a feature exhausting its 3 attempts (file an issue,
skip, continue). Opening a PR, filing an issue and pushing commits are all non-interactive (`gh`, `git`)
and need no human.

## Tools and environment (no human setup mid-run)

Everything a Done section checks runs non-interactively in Codex's environment:
- `make verify` needs the Rust toolchain (cargo, clippy, rustfmt) and the review-tooling deps already in
  the repo — assume they are installed; if a toolchain piece is missing, that is an environment setup to
  report once at the start, not a per-feature blocker.
- Compile-fail tests use `trybuild`, a dev-dependency added to `Cargo.toml` — no system tool.
- The changelog fragment: write the YAML file directly under `.changes/unreleased/` (the format is simple)
  if `make changelog-new` / the `changie` tool / Go is not available. Do not block on the tool.
- Never require a tool that needs interactive setup or a human. If a Done check names one that is absent,
  substitute the equivalent non-interactive check and say which was used.

## Waves (dependency order)

Nothing in a wave may start before the earlier waves are green. Within a wave, features are independent
and may be built in any order (or in parallel worktrees).

**Wave 0 — foundation + the offline backend (blocks everything):**
`core-types` · `transport-auth` · `errors-retries` · `client-simulator`

**Wave 1 — core data plane:**
`bucket-crud` · `keys-crud` · `keys-multi-bucket` · `files-list` · `files-metadata` · `files-upload` · `files-download-content` · `urls-native-download`

**Wave 2 — large files, by-id, server-side copy:**
`large-multipart` · `large-concurrent-parts` · `large-resume` · `large-unbound-incremental` · `large-parallel-download` · `files-download-by-id` · `files-server-side-copy`

**Wave 3 — settings, lock, encryption, notifications, client:**
`bucket-cors` · `bucket-lifecycle` · `bucket-replication-config` · `bucket-replication-helper` · `bucket-default-lock` · `bucket-notification-rules` · `bucket-inbound-webhook` · `files-hide` · `files-delete-version` · `enc-sse-b2` · `enc-sse-c` · `lock-per-file-retention` · `lock-legal-hold` · `lock-bypass-governance` · `client-auth-persistence` · `client-progress`

**Wave 4 — previously deferred, now in scope:** `client-sync` · `large-compose-mixed`

## The demo is the acceptance gate

`../rust-sdk-demo` is a sibling checkout: a client's-eye harness with one stub per capability. It runs
against the SDK's in-crate simulator (offline, no credentials), so it is part of the autonomous loop.

- After **Wave 0**, enable the SDK dependency in `../rust-sdk-demo/Cargo.toml` (uncomment the `b2-sdk` path
  line) and wire the `DemoCtx` to build a simulator-backed `Client`. From then on the demo compiles.
- Each feature's plan includes filling that capability's demo module (`../rust-sdk-demo/src/capabilities/<mod>.rs`)
  with a **thorough set of named conformance subchecks** — one per behavior, edge and error path the spec
  lists (the blazer-demo `runAll`/`subcheck` pattern; 7–15 per capability), written **TDD** (red → green),
  via the shared `Checks` harness. The capability reports `PASS` only when **every** subcheck passes. That
  is part of the feature's green condition. See each plan's "Conformance subchecks" section and the demo
  README.
- The **foundation** has no demo stub — it is proven by its own unit tests (`make verify`) and exercised
  indirectly by every feature the demo runs.
- Live B2 (`B2_DEMO_MODE=live`) is a **separate, human-triggered** pass, never part of the overnight loop.

## Simulator support (every capability must reach demo `PASS`)

The in-crate simulator previously implemented only a subset of B2 (see `client-simulator`), and this plan
used to let the capabilities below stay `Skipped` in the demo on the strength of their unit tests alone.
That carve-out is removed: **every capability, including these, must now implement the simulator
endpoints it needs and reach a demo `PASS`.** The unit-test coverage already built for them stays; the
demo `PASS` is additional, not a replacement.

- **Already simulator-supported (unchanged, demo already reaches `PASS`):** `bucket-crud`, `files-list`,
  `files-metadata`, `files-upload`, `files-download-content`, `files-download-by-id`, `large-multipart`,
  `large-concurrent-parts`, `large-unbound-incremental`, `large-parallel-download`, `files-delete-version`,
  `bucket-cors`, `bucket-lifecycle`, `bucket-replication-config`, `bucket-replication-helper`,
  `bucket-default-lock`, `enc-sse-b2`, `enc-sse-c`, `bucket-inbound-webhook` (pure, no endpoint),
  `client-auth-persistence`, `client-progress`.
- **Newly in scope — add the simulator endpoint(s) and a demo `PASS` for each:** `keys-crud`,
  `keys-multi-bucket`, `files-hide`, `large-resume`, `files-server-side-copy`, `urls-native-download`,
  `bucket-notification-rules`, `lock-per-file-retention`, `lock-legal-hold`, `lock-bypass-governance`.
  `large-resume` additionally needs its demo module filled in (`../rust-sdk-demo/src/capabilities/large_resume.rs`
  currently skips unconditionally) alongside the simulator support for unfinished-upload and part-listing
  endpoints.
- **`client-simulator` (foundation, Wave 0):** foundation modules normally have no demo stub (see "The demo
  is the acceptance gate" above), but this one is the backend every other demo check runs against and is
  not otherwise reported as a standalone result. Add an explicit demo capability for it with its own
  conformance subchecks, so it reports `PASS` rather than being implied only by the others passing.
- **Newly in scope — full feature build, not simulator-only:** `client-sync`, `large-compose-mixed`
  (Wave 4). These were previously deferred entirely; they now need their SDK feature implemented per their
  existing `docs/product-specs/features/<slug>/{intent,spec}.md` and plan, simulator endpoint support, and
  a demo `PASS`, exactly like any other Wave feature.

## What is out of scope for the autonomous run

- Publishing a release (hook-gated; `RELEASE.md`).
- Merging any PR (human only).
- Live-B2 testing in the loop (watched pass only).
- The three "confirm live before release" items flagged in the specs (`bucket-default-lock` clear form,
  SSE-C re-key, compliance-refusal codes) — built to the spec's recommendation, confirmed live later.

## Bottom line

The run is complete when `make verify` is green, the simulator demo is all-`PASS` with **no capability left
`Skipped`**, and every requirement has a revert-sensitive test. Anything that cannot reach green becomes a
filed issue and a `Skipped` stub, and the run keeps going — but `Skipped` is now a failure state to resolve,
not an accepted end state for any capability.
