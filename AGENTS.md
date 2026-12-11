# AGENTS.md

Single source of truth for AI agents working on the Backblaze B2 SDK for Rust.
`CLAUDE.md` points here: **edit this file, not that one**.

This is a map, not a manual. Follow the pointers to the real source of truth.

## Repository map

| Where | What |
|---|---|
| [`ARCHITECTURE.md`](ARCHITECTURE.md) | Module responsibilities and dependency rules. Read before touching `src/`. |
| [`docs/index.md`](docs/index.md) | Index of all contributor docs. |
| [`docs/product-specs/`](docs/product-specs/README.md) | Per-feature `intent.md` + `spec.md` (numbered requirements R1..): 34 capabilities under `features/`, 3 shared modules under `foundation/`. |
| [`docs/exec-plans/active/`](docs/exec-plans/active/rust-sdk-build/plan.md) | Build plans. **To implement the SDK, start at [`rust-sdk-build/plan.md`](docs/exec-plans/active/rust-sdk-build/plan.md)** — the goal, wave order and loop. |
| [`docs/b2-contracts.md`](docs/b2-contracts.md) | B2 behavior facts and SDK conventions, with the source and test that pin each. Read before touching any B2 call. |
| [`docs/testing.md`](docs/testing.md), [`docs/testing-standard.md`](docs/testing-standard.md) | Test levels and the TDD loop; what evidence a PR carries. |
| [`docs/design-docs/`](docs/design-docs/index.md) | Recorded design decisions and threat models (credentials). |
| [`.claude/skills/`](.claude/skills/ai-native-sdlc/SKILL.md) | The AI-native SDLC plays; start with `ai-native-sdlc`. |
| [`REVIEW.md`](REVIEW.md) | Review passes, the AI reviewer contract, how to answer findings, who approves. |
| [`docs/review-process.md`](docs/review-process.md) | Review layers, risk tiers ([`.github/review-policy.json`](.github/review-policy.json)), metrics, admin setup. [`docs/review-lessons.md`](docs/review-lessons.md) holds recurring findings. |
| [`evals/reviewer/`](evals/reviewer/README.md) | Reviewer eval cases from past bugs and clean PRs. |
| [`CONTRIBUTING.md`](CONTRIBUTING.md) | Contributor setup, contribution license grant, changelog entries. |
| [`RELEASE.md`](RELEASE.md) | Release steps and the `make release-check` security gate. |
| [`SECURITY.md`](SECURITY.md) | Vulnerability reporting and the security-relevant areas. |
| `.changes/` | changie fragments; `CHANGELOG.md` is generated from them, never hand-edited. |
| [`src/`](src/lib.rs) | The `b2-sdk` library crate. Built from the specs in `docs/product-specs/` and the plans in `docs/exec-plans/active/`; the layout is in [`ARCHITECTURE.md`](ARCHITECTURE.md). |
| `rust-sdk-demo` (local sibling checkout) | A sibling client-perspective demo/acceptance harness: one stub per capability, run against the in-crate simulator. Fill each stub as its feature lands. |
| [`../b2-sdk-typescript`](https://github.com/backblaze-labs/b2-sdk-typescript) | Sibling SDK. Reference for API surface, simulator-based testing and wire shapes; not a template to copy line by line. |

## AI-native SDLC

Larger changes follow the artifact chain `docs/product-specs/features/<slug>/intent.md` (or `foundation/<slug>/intent.md`)
(problem, in the originator's words) -> `spec.md` (numbered requirements R1..) ->
`docs/exec-plans/active/<slug>/plan.md` (files, order, proof), with a human
approving each hand-off. Never mark an artifact approved on someone's behalf.
Start with the `ai-native-sdlc` skill, which routes to the next `sdlc-*` play
from what exists. Small, low-blast-radius changes can go straight to a planned PR.

## Commands

The toolchain lives in the `b2-sdk-rust` conda env locally
(`conda run -n b2-sdk-rust <cmd>`); CI uses rustup stable.

```bash
make verify   # the one gate: fmt check, clippy -D warnings, tests, docs, review-tooling tests (mirrors CI)
make fmt      # cargo fmt --all
make test     # cargo test --all-targets, then cargo test --all-targets --all-features
make clippy   # cargo clippy --all-targets --all-features -- -D warnings
make doc      # RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features
make changelog-new     # add a changie fragment (needs Go; in the conda env)
make changelog-check   # what the changelog workflow runs (BASE_REF=origin/main)
make release-test      # workflow/Changie regression tests; setup in CONTRIBUTING.md
make release-check     # release security gate (gh, jq, cargo-audit); see RELEASE.md
make release-tag-check TAG=vX.Y.Z # verify a release tag from a trusted main checkout
make zizmor            # audit .github/workflows/ (run after any workflow edit)
make review-metrics    # review-health report (DAYS=30)
```

Every PR that changes `src/` or `Cargo.toml` adds a `.changes/unreleased` fragment
(see [CONTRIBUTING.md](CONTRIBUTING.md#changelog-entries)).

Run `make verify` before reporting any task complete and paste its output. A
healthy run ends with `verify: OK`. If a test fails, fix the code, not the test.

## Conventions

- Rust edition 2024, stable toolchain. No `unsafe` (`#![forbid(unsafe_code)]`).
- Public items carry rustdoc (`#![warn(missing_docs)]`; `make doc` denies warnings).
- Never log, `Debug`-print, or include in errors an application key, master key
  or authorization token. Wrap secrets in a type whose `Debug` redacts.
- Credentials come from `B2_APPLICATION_KEY_ID` / `B2_APPLICATION_KEY`
  (master-key-only flows: `B2_MASTER_KEY_ID` / `B2_MASTER_KEY`), matching the
  sibling SDKs.
- Unit tests run offline. Live B2 integration tests skip cleanly when those env
  vars are absent.
- Wire shapes cite the Backblaze B2 API docs, not assumptions.
- Keep PRs small enough to review, debug and revert. Large or risky new behavior
  goes behind an off-by-default `unstable-<name>` Cargo feature (RELEASE.md).

## Things agents get wrong

<!-- Add each mistake the team has corrected twice, in the PR that corrects it. -->
- None recorded yet.

## CI

Every `pull_request`-triggered job carries the Dependabot guard
`if: ${{ github.actor != 'dependabot[bot]' && github.event.pull_request.user.login != 'dependabot[bot]' }}`.
Keep it on every job you add. Pin third-party actions to a commit SHA. Workflows intended as required checks also trigger on `merge_group` for the proposed merge queue; the queue and required checks are not currently enforced by the active rulesets. Run `make zizmor` after editing a workflow.

## Git and commit policy

- Commit subject: one line, under 72 chars, Conventional-Commits prefix
  (`feat:`, `fix:`, `docs:`, `test:`, `refactor:`, `chore:`, `ci:`).
- Never add AI attribution: no `Co-Authored-By` trailer, no tool name in the
  subject or body.
- Before opening a PR, run a fresh-context review of the diff (`/code-review`,
  `/security-review`, or the `reviewer` then `verifier` subagents) and fix or
  answer each finding. Fill the PR template, including `Directed by: @login`,
  Testing, Risk and How to revert.
- Answer every review finding starting with `Fixed`, `Wrong`, `Intentional` or
  `Didn't matter`, then resolve the thread (REVIEW.md, "Answering findings").
- Agents never approve or merge their own PRs. Human approvals follow the risk
  tier from the `review-risk` check (docs/review-process.md). The person directing
  an agent owns its PR: they approve it and fix what it breaks.
- Ship security or bug-fix patches first and alone; breaking changes get a separate release.
  Pre-1.0 patches contain only the fix, nothing marked breaking.
- `cargo publish` is gated by a hook (`.claude/hooks/publish-gate.sh`):
  releases follow [RELEASE.md](RELEASE.md), never an agent session. The tag workflow
  stays in rehearsal mode until a human enables `CARGO_PUBLISH_ENABLED`; a private
  repository cannot publish through it. Never change those controls to verify setup.
