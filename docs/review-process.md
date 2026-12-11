---
type: reference
title: "Review process"
description: "Review layers, risk tiers and metrics."
status: active
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Review process: layers, tiers and metrics

How this repo keeps review fast without letting bugs through, adapted from
[How the Claude Code team does code review](https://claude.dev/blog/solving-code-review-at-anthropic/).
The goal: most PRs merge with at most one human in the loop, who can be the
author, with no rise in reverts. Instead of asking "did a human read the code?",
ask "what could go wrong, and which check, automated or human, should catch it?".

[`REVIEW.md`](../REVIEW.md) is the reviewer-facing contract. This file is the
system around it. The active rulesets require one approval, pull requests, linear history, and prohibit deletion and force pushes; checks and conversation resolution are not enforced. Items marked **admin** need a repo admin and are listed in the
[setup checklist](#repo-admin-setup).

## The layers

| # | Layer | In this repo |
|---|---|---|
| 1 | Verification before the PR | `make verify` (the CI mirror); the rustfmt hook and the `cargo publish` gate in [`.claude/settings.json`](../.claude/settings.json); `/code-review`, `/security-review`, `/simplify` or the [`reviewer`](../.claude/agents/reviewer.md) and [`verifier`](../.claude/agents/verifier.md) subagents in a fresh context; [`AGENTS.md`](../AGENTS.md) kept short. |
| 2 | AI review on every PR | `claude-review` in [`ai-review.yml`](../.github/workflows/ai-review.yml), following the REVIEW.md contract. Or managed Code Review for Claude Code at **Deep** depth (**admin**): this SDK holds credentials, so one missed bug is expensive. |
| 3 | Security review on every PR | `security-review` in `ai-review.yml`, guided by [`security-review-instructions.txt`](../.github/security-review-instructions.txt); CodeQL, `cargo-audit` and zizmor. Review findings require human resolution; the active rulesets do not enforce conversation resolution. |
| 4 | Blocking automated checks | `verify`, `changelog`, `review-risk`, `security-review`, `cargo-audit`, `zizmor`, CodeQL, listed as required in the proposed [`.github/rulesets/main.json`](../.github/rulesets/main.json), but not currently required by the active GitHub rulesets. The PR template asks for Testing, Risk and How to revert; the person who directed the change signs off. |
| 5 | Risk-tiered human approval | The `review-risk` check (not currently a required check) with [`.github/review-policy.json`](../.github/review-policy.json) (see [Risk tiers](#risk-tiers)); [`CODEOWNERS`](../.github/CODEOWNERS) for paths that always need a person. |
| 6 | Merge queue and staged release | The proposed ruleset enables a merge queue and workflows support `merge_group`; the active rulesets currently have no merge queue or required status checks. New behavior ships behind an `unstable-*` Cargo feature, releases go out as `-rc` first, and `cargo yank` plus a patch is the rollback ([RELEASE.md](../RELEASE.md)). |
| 7 | Detection and improvement | Weekly [`review-metrics`](../.github/workflows/review-metrics.yml) with the revert guardrail and a circuit breaker; [`nightly-review`](../.github/workflows/nightly-review.yml) over existing code; [`reviewer-evals`](../.github/workflows/reviewer-evals.yml) built from past bugs. Every revert or incident asks which layer should have caught it. |

## Risk tiers

The change sets the tier, not the author. The `review-risk` check
([`scripts/review_risk.py`](../scripts/review_risk.py)) runs from the base branch,
classifies every changed path with the first matching rule in the policy, and
takes the PR's riskiest file:

| Tier | Paths (summary) | Human approvals |
|---|---|---|
| low | docs, examples, changelog fragments, tests | 0 once automated review and checks are green |
| medium | other `src/`, `REVIEW.md`, `AGENTS.md`, agent configuration | 1 |
| high | CI workflows, review policy, rulesets, agent hooks, `scripts/`, `evals/`, `Cargo.toml`, `.changie.yaml`, `src/auth`, `src/http`, `src/raw`, `src/s3`, `src/partner` | 2 |

- Authors outside `trustedAuthors` (and every bot or agent author) need one more.
- The `needs-human-review` label forces at least one. The AI reviewer adds it when
  it answers `Needs human review: yes`; that is the second classifier, asking
  whether this change needs a person regardless of its paths. Anyone can add it.
- Only human approvals count: bot, Copilot and agent approvals never do, and
  neither does the author's own.
- On an agent-authored PR the body names the person who directed it
  (`Directed by: @login`), and that person must be one of the approvers. On a PR a
  person opened from an agent session, that person is the author and owns it.
- An approval covers one commit. A new push needs a fresh approval; a human
  "changes requested" blocks until it is dismissed or replaced.
- Circuit breaker: when the weekly revert share passes
  `circuitBreaker.revertShareMax`, `review-metrics` fails and a code owner sets
  `circuitBreaker.tightened`, adding one approval to every tier until it recovers.
- Start strict and loosen with evidence from the metrics, never the other way.
  Review the tier paths for `src/` against the
  [architecture module map](../ARCHITECTURE.md#module-map) when the crate layout changes.

## Where humans stay in the loop

Direction, scope and taste (whether to build it at all); risky code
(credentials, transport, wire protocol, release and CI); architecture others will
copy; and reading the evidence (test output, commands run, reviewer findings). If
you cannot say what the checks would miss, do a real review instead of a quick
approval. Raise a different direction early in the issue or intent, not as a
blocking comment on a finished PR; closing a PR is cheap. You land it, you own it,
and incident reviews look at which layer missed it, not at who.

## Metrics

[`scripts/review_metrics.py`](../scripts/review_metrics.py) runs weekly and on
demand (`make review-metrics DAYS=30`). For merged PRs it reports:

- human approvals and human comments per PR (median, p95);
- hours waiting on the first human review;
- automated review rounds per PR, the share passing in one round, and the share
  needing five or more;
- how authors answered automated findings: `Fixed`, `Wrong`, `Intentional`,
  `Didn't matter` (the first word of the reply that resolves a thread; see
  REVIEW.md), and how many went untagged;
- the revert share, the guardrail: if it rises, human time was moved, not saved.

## Improving the reviewer

- Every revert or incident becomes a lesson in
  [`review-lessons.md`](review-lessons.md) and a reviewer eval case
  ([`evals/reviewer/`](../evals/reviewer/README.md)): the PR that caused it, and the
  finding the reviewer should have made, confirmed by someone who knows that code.
  Known-clean PRs go in as clean cases, to count noise.
- When REVIEW.md, AGENTS.md, the review prompt or the model changes,
  `reviewer-evals` rescores it; keep the change only if the score goes up.
- Findings answered `Wrong` or `Didn't matter` more than once move into
  REVIEW.md's skip rules or the declined list in `review-lessons.md`.
- A comment flagged twice is fixed at the source: a lint, a test, a hook, or a line
  in `AGENTS.md`.
- Catch real bugs first, then cut rounds. Noise costs more when the author is an
  agent, because each nit triggers another commit and another round.

## Repo admin setup

- [ ] Add the `ANTHROPIC_API_KEY` repository secret (enables `ai-review`,
      `nightly-review` and `reviewer-evals`), or enable managed Code Review for
      Claude Code at Deep depth and drop the `claude-review` job.
- [ ] Import [`.github/rulesets/main.json`](../.github/rulesets/main.json)
      (Settings → Rules → Rulesets → Import): pull request required, code-owner
      review, stale approvals dismissed, last-push approval, conversation
      resolution, required checks, merge queue, linear history, no force pushes.
- [ ] Require approval for workflow runs from outside contributors (PR content is
      untrusted input to the AI reviewers).
- [ ] Enable private vulnerability reporting.
- [ ] Create the `skip-changelog`, `needs-human-review` and `nightly-review` labels.
- [ ] Keep `trustedAuthors` and `CODEOWNERS` current; add a second owner per area.

Not adopted yet: an LLM tier classifier (paths plus the `needs-human-review`
label stand in), parallel bug-hunting agents with verifier voting (use managed
Code Review for that), and automatic overnight fix rounds.
