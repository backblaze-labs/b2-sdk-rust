# Review instructions

For human reviewers and review agents, owned by the code owners in
`.github/CODEOWNERS`. An agent's findings never approve or block on their own, and
the agent that wrote a change never reviews it. The system around this file
(layers, risk tiers, metrics) is in [docs/review-process.md](docs/review-process.md).

## What failure looks like here

The SDK fails by sending the wrong request to B2 (a dropped, extra or mis-shaped
field), by leaving resources behind (unfinished large files, keys, buckets created
by tests), by hanging (a future that never resolves, a lock held across an
`.await`), by panicking on server input, by breaking callers on a minor bump, or by
leaking a credential into a log, `Debug` output or error. A test that passes either
way is also a failure: it claims coverage it does not give.

## Before the passes

1. Read the linked issue and, if present, `intent/<slug>/spec.md` and `plan.md`.
2. Merge the PR onto current `main` locally and run `make verify`. Say what you ran.
3. For each behavior the PR claims to fix or add, revert that line and confirm a
   test fails. Name any behavior no test pins.

## Passes

Tag each finding with its pass.

- **Bugs**: logic errors, off-by-one thresholds, `unwrap`/`expect`/indexing that
  can panic on server input, error paths that leak resources, cancellation safety
  (a dropped future leaving state half written), locks held across `.await`. On a
  bug fix, check the root cause is fixed, not the symptom.
- **Wire**: the request body matches the B2 docs for the API version used; omitted
  vs `null` vs `[]` is deliberate (`skip_serializing_if`); updates send only fields
  the caller changed; retry, reauth and `Retry-After` behave like sibling calls;
  unknown response fields do not fail deserialization.
- **Security**: secrets (application keys, auth tokens, SSE-C keys) never logged,
  `Debug`-printed or put in errors; capability checks fail closed; integer
  conversions are checked (`try_from`, not `as`). The `security-review` job goes
  deeper ([instructions](.github/security-review-instructions.txt)).
- **Compatibility**: public API changes per Cargo semver (a new public field on a
  non-`#[non_exhaustive]` struct, a new enum variant, a new trait method, a changed
  signature or an MSRV bump are breaking); returned shapes and defaults. Each needs
  a `**Breaking:**` changelog entry that says what callers must do. Compare with
  `b2-sdk-python`, `b2-sdk-typescript` and the `b2` CLI.
- **Compliance**: the change matches the issue, `spec.md` and `plan.md`; the PR
  description matches the code; a `.changes/unreleased` entry exists and reads well
  for users; rustdoc says what is not supported; `AGENTS.md` and this file are
  updated when the change makes them stale.

## AI reviewer contract

The automated reviewer (the `AI review` workflow, managed Code Review,
`/code-review`, or the `reviewer` subagent) follows these rules. Human reviewers
hold it to them, and the code owners check periodically that it does (the
`reviewer-evals` score and the weekly `review-metrics` report).

1. **Read the whole repo, not just the diff.** Check the change against the PR's
   stated intent (body, linked issue, `intent/<slug>/`), `AGENTS.md` and this file.
   Ask whether it solves the problem, fits the system, and breaks nothing else.
2. **Evidence or silence.** Every finding cites `path:line` and the concrete input
   or sequence that goes wrong. Never infer a bug from a name; read the code. If
   you could not verify something (no live B2, no simulator), say so.
3. **Severity tags.** Prefix each inline finding with:
   - `Important`: breaks existing callers, sends a wrong request to B2, loses or
     leaks data or credentials, hangs or panics, or leaves resources behind. A
     claimed behavior with no test pinning it is Important.
   - `Nit`: style, naming, comments.
   - `Pre-existing`: a real bug this PR did not introduce. It does not block this
     PR and is not attributed to the author; suggest an issue.
4. **Cap nits at 3 per round**; summarize the rest as a count. Drop style-only,
   diagnostic and cleanup-only findings that change no behavior.
5. **Flag the class, once.** When the same bug appears at several sites, post one
   finding that names the class and lists every site. Never post a finding again
   once it is on the PR, resolved or not, or one listed as declined in
   [review-lessons.md](docs/review-lessons.md#findings-that-were-declined-do-not-re-litigate).
6. **Skip** generated and vendored paths (`CHANGELOG.md`, `.changes/v*.md`,
   `Cargo.lock`, `target/`) and what CI already enforces (rustfmt, clippy, rustdoc
   warnings, zizmor).
7. **Rounds converge.** From the third round on, review only the diff since the
   last reviewed commit. After three rounds with Important findings still open,
   stop line-level review and ask the author to reconsider the approach.
8. **The summary's first line is a count**, for example
   `2 Important, 1 Nit, 0 Pre-existing`, or `No issues found.` when nothing needs
   fixing. Then `Needs human review: yes|no`, with a reason when yes (design
   direction, a pattern others will copy, or a risky area); yes adds the
   `needs-human-review` label. Then the round number and the reviewed commit.
9. **Findings, never approvals.** An agent's approval never counts toward a
   required human approval.

## Answering findings

Every finding gets an answer before merge; required conversation resolution
enforces it. Start the reply with one of these words, so the weekly metrics can
measure the reviewer's noise:

- `Fixed`: in which commit, and how.
- `Wrong`: a false positive, and why.
- `Intentional`: the behavior is deliberate; cite the spec or the decision.
- `Didn't matter`: real but not worth changing, or out of scope (link the issue).

Then resolve the thread. Never resolve one silently. When the reviewer repeatedly
flags the same thing, fix the source instead: a lint rule, a test, a hook, or a
line in `AGENTS.md`, this file or `review-lessons.md`.

## Who approves

The change, not the author, sets the risk tier. The `review-risk` check classifies
the changed paths with [`.github/review-policy.json`](.github/review-policy.json):
**low** (docs, tests, examples, fragments) needs no human approval once the
automated checks are green, **medium** (ordinary source and agent configuration)
needs one, **high** (CI, review policy, release tooling, `Cargo.toml`, auth,
transport, raw wire, S3, Partner) needs two. Authors outside the trusted list need
one more, the `needs-human-review` label forces at least one, and an agent-authored
PR needs the approval of the person who directed it. Only human approvals of the
current head commit count.

## Reviewer checklist

1. Is CI green (`make verify`, changelog, review-risk, security)?
2. Do the tests fail when the change is reverted?
3. Do wire shapes match the cited B2 docs?
4. Is every finding answered (`Fixed`, `Wrong`, `Intentional`, `Didn't matter`)?
5. Are the PR template's Testing, Risk and How to revert filled in, and can you say
   what the checks would miss? If not, do a real review instead of a quick approval.
6. Is the change small and scoped, with a Conventional-Commits subject and no AI
   attribution?

## Format

Start with the count line, then what you checked and against what (issue number,
live B2 or simulator, commands run). Then a table sorted by severity:
`Severity | File:Line | Pass: finding`.
