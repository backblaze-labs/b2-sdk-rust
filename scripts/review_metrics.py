#!/usr/bin/env python3
"""Review health metrics over recently merged PRs (see docs/review-process.md).

    python3 scripts/review_metrics.py [days]

Prints, for PRs merged in the last `days` (default 30): human approvals and human
comments per PR, hours waiting on the first human review, automated review rounds
per PR, how authors answered automated findings (fixed, wrong, intentional,
didn't matter), and the revert share as the guardrail. Exits 1 when the revert
share trips the circuit breaker in .github/review-policy.json. Needs
GITHUB_REPOSITORY and an authenticated `gh`.
"""

import json
import math
import os
import re
import subprocess
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from review_risk import is_agent  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
MIN_PRS_FOR_BREAKER = 10
QUERY = """query($q: String!, $endCursor: String) {
  search(query: $q, type: ISSUE, first: 50, after: $endCursor) {
    pageInfo { hasNextPage endCursor }
    nodes { ... on PullRequest {
      number title createdAt mergedAt author { login }
      reviews(first: 100) { nodes { state submittedAt author { login __typename } } }
      comments(first: 100) { nodes { body author { login __typename } } }
      reviewThreads(first: 100) { nodes { comments(first: 50) { nodes { body author { login __typename } } } } }
    } }
  }
}"""
SUMMARY_LINE = re.compile(r"^\s*(\d+ Important\b|No issues found)", re.I)
RESPONSES = {
    "fixed": re.compile(r"^\W*fixed\b", re.I),
    "wrong": re.compile(r"^\W*(wrong|false positive)\b", re.I),
    "intentional": re.compile(r"^\W*intentional\b", re.I),
    "didn't matter": re.compile(r"^\W*(didn'?t matter|did not matter|out of scope)\b", re.I),
}


def percentile(values, p):
    """Nearest-rank percentile, or None with no samples."""
    if not values:
        return None
    ordered = sorted(values)
    return ordered[max(1, math.ceil(p / 100 * len(ordered))) - 1]


def parse_time(s):
    return datetime.fromisoformat(s.replace("Z", "+00:00"))


def measure(pr):
    """Per-PR review measurements."""
    author = (pr.get("author") or {}).get("login")

    def human(a):
        return not is_agent(a) and a["login"] != author

    reviews = pr["reviews"]["nodes"]
    approvals = len({r["author"]["login"] for r in reviews if r["state"] == "APPROVED" and human(r["author"])})
    threads = [t["comments"]["nodes"] for t in pr["reviewThreads"]["nodes"]]
    thread_comments = [c for t in threads for c in t]
    human_comments = sum(1 for c in pr["comments"]["nodes"] + thread_comments if human(c["author"]))
    first = sorted(parse_time(r["submittedAt"]) for r in reviews if human(r["author"]) and r.get("submittedAt"))
    wait = (first[0] - parse_time(pr["createdAt"])).total_seconds() / 3600 if first else None
    summaries = sum(
        1 for c in pr["comments"]["nodes"] if is_agent(c["author"]) and SUMMARY_LINE.match(c.get("body") or "")
    )
    rounds = summaries or sum(1 for r in reviews if is_agent(r["author"]))
    responses = {k: 0 for k in RESPONSES}
    findings = 0
    for t in threads:
        if not t or not is_agent(t[0]["author"]):
            continue
        findings += 1
        for c in t[1:]:
            if is_agent(c["author"]):
                continue
            kind = next((k for k, rx in RESPONSES.items() if rx.match(c.get("body") or "")), None)
            if kind:
                responses[kind] += 1
                break
    return {
        "approvals": approvals,
        "human_comments": human_comments,
        "wait_hours": wait,
        "ai_rounds": rounds,
        "findings": findings,
        "responses": responses,
        "revert": re.match(r"revert\b", pr["title"], re.I) is not None,
    }


def report(rows, days):
    def stat(values, digits=0):
        fmt = lambda v: "n/a" if v is None else f"{v:.{digits}f}"  # noqa: E731
        return f"{fmt(percentile(values, 50))} / {fmt(percentile(values, 95))}"

    def share(n):
        return f"{100 * n / len(rows):.1f}%" if rows else "n/a"

    waits = [r["wait_hours"] for r in rows if r["wait_hours"] is not None]
    reverts = sum(r["revert"] for r in rows)
    many = sum(r["ai_rounds"] >= 5 for r in rows)
    one = sum(r["ai_rounds"] <= 1 for r in rows)
    findings = sum(r["findings"] for r in rows)
    answered = {k: sum(r["responses"][k] for r in rows) for k in RESPONSES}
    unanswered = findings - sum(answered.values())
    return "\n".join(
        [
            f"### Review metrics, last {days} days ({len(rows)} merged PRs)",
            "",
            "| Metric | Median / p95 |",
            "|---|---|",
            f"| Human approvals per PR | {stat([r['approvals'] for r in rows])} |",
            f"| Human comments per PR | {stat([r['human_comments'] for r in rows])} |",
            f"| Hours waiting on the first human review ({len(waits)} PRs) | {stat(waits, 1)} |",
            f"| Automated review rounds per PR | {stat([r['ai_rounds'] for r in rows])} |",
            "",
            f"Passed in one automated round: {one} ({share(one)}). 5+ rounds: {many} ({share(many)}).",
            f"Automated findings: {findings}; answered "
            + ", ".join(f"{k} {v}" for k, v in answered.items())
            + f"; untagged {unanswered}.",
            f"Guardrail, reverts: {reverts} ({share(reverts)}).",
        ]
    )


def breaker_tripped(rows, policy):
    limit = policy.get("circuitBreaker", {}).get("revertShareMax")
    if limit is None or len(rows) < MIN_PRS_FOR_BREAKER:
        return False
    return sum(r["revert"] for r in rows) / len(rows) > limit


def main():
    repo = os.environ.get("GITHUB_REPOSITORY")
    if not repo:
        sys.exit("GITHUB_REPOSITORY is required")
    days = int(sys.argv[1]) if len(sys.argv) > 1 else 30
    if days <= 0:
        sys.exit("days must be a positive integer")
    since = (datetime.now(timezone.utc) - timedelta(days=days)).date().isoformat()
    out = subprocess.run(
        ["gh", "api", "graphql", "--paginate", "--slurp", "-f", f"query={QUERY}",
         "-f", f"q=repo:{repo} is:pr is:merged merged:>={since}"],
        check=True, capture_output=True, text=True,
    ).stdout
    prs = [n for page in json.loads(out) for n in page["data"]["search"]["nodes"]]
    rows = [measure(p) for p in prs]
    text = report(rows, days)
    policy = json.loads((ROOT / ".github/review-policy.json").read_text())
    tripped = breaker_tripped(rows, policy)
    if tripped and not policy["circuitBreaker"].get("tightened"):
        text += (
            "\n\n**Circuit breaker tripped:** the revert share is over "
            f"{policy['circuitBreaker']['revertShareMax']:.0%}. A code owner sets "
            "`circuitBreaker.tightened` to true in .github/review-policy.json (one more approval on every tier)."
        )
    print(text)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as fh:
            fh.write(text + "\n")
    sys.exit(1 if tripped and not policy["circuitBreaker"].get("tightened") else 0)


if __name__ == "__main__":
    main()
