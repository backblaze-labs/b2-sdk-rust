# Reviewer evals

Regression tests for the automated reviewer (`REVIEW.md`, `AGENTS.md`, the
`ai-review.yml` prompt and the model). `scripts/reviewer_evals.py` reviews each
case's diff with the reviewer contract and grades the findings. The
`reviewer-evals` workflow runs it daily and on PRs that change the reviewer's
configuration; a PR fails if the score drops below `baseline.json`. Keep a
reviewer change only when the score goes up, and raise the baseline in the same PR.

## Where cases come from

- **Bug cases**: every revert, incident or post-release fix. The case is the PR that
  introduced the bug (`base`..`head` commits), plus the finding the reviewer should
  have made, confirmed by someone who knows that code.
- **Clean cases**: merged PRs that never needed a fix. They measure noise: an
  `Important` finding on a clean case is a false positive.

## Case schema (`cases/<name>.json`)

```json
{
  "name": "update-bucket-sends-unchanged-fields",
  "source": "PR #12, reverted in #15",
  "kind": "bug",
  "base": "<sha before the change>",
  "head": "<sha of the change>",
  "expected": [
    { "path": "src/bucket.rs", "line": 120, "tolerance": 5, "class": "update sends fields the caller did not change" }
  ]
}
```

`kind` is `bug` or `clean`; a clean case has no `expected`. A bug case passes when
every expected finding is matched by an `Important` finding in the same file within
`tolerance` lines; a clean case passes when the reviewer reports no `Important`
finding. The score is the share of passing cases.
