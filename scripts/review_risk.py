#!/usr/bin/env python3
"""Risk-tiered human approval gate (see docs/review-process.md).

    python3 scripts/review_risk.py

The `review-risk` PR check. Classifies the PR's changed files with
.github/review-policy.json, then requires that many human approvals on the
current head commit. Bot and agent approvals never count, nor does the author's
own; an approval of an older commit does not cover new commits. On a PR opened
by an agent, the person who directed it (`Directed by: @login` in the PR body)
must be one of the approvers. Needs GH_TOKEN, GITHUB_REPOSITORY and PR_NUMBER.
The workflow runs this file from the base branch, so a PR cannot loosen its own
gate.
"""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

TIERS = ["low", "medium", "high"]
ROOT = Path(__file__).resolve().parent.parent


def glob_to_regex(glob):
    """Compile a path glob (`*` within a segment, `**` across segments)."""
    out, i = "", 0
    while i < len(glob):
        c = glob[i]
        if glob.startswith("**", i):
            slash = glob[i + 2 : i + 3] == "/"
            out += "(?:.*/)?" if slash else ".*"
            i += 3 if slash else 2
            continue
        out += "[^/]*" if c == "*" else re.escape(c)
        i += 1
    return re.compile(f"^{out}$")


def is_agent(user):
    """Bots, apps and Copilot never count as a human reviewer."""
    if not user:
        return True
    login = user.get("login", "")
    return (
        user.get("type") == "Bot"
        or user.get("__typename") == "Bot"
        or re.search(r"\[bot\]$", login, re.I) is not None
        or re.match(r"copilot", login, re.I) is not None
    )


def directed_by(body):
    """The login named on a `Directed by: @login` line of the PR body, if any."""
    m = re.search(r"^\s*Directed by:\s*@([A-Za-z0-9-]+)", body or "", re.M | re.I)
    return m.group(1) if m else None


def classify(files, author, labels, policy, author_is_agent=False):
    """Return (tier, required approvals, reasons) for a change."""
    rules = [(r, [glob_to_regex(p) for p in r["paths"]]) for r in policy["rules"]]
    tier, reasons = "low", []
    for f in files:
        rule = next((r for r, ms in rules if any(m.match(f) for m in ms)), None)
        file_tier = rule["tier"] if rule else "medium"
        if TIERS.index(file_tier) > TIERS.index(tier):
            tier = file_tier
        if file_tier != "low":
            reason = f"{file_tier}: {rule['why'] if rule else 'unclassified path'}"
            if reason not in reasons:
                reasons.append(reason)
    required = policy["approvals"][tier]
    if author_is_agent or author not in policy["trustedAuthors"]:
        required += policy["untrustedAuthorExtraApprovals"]
        reasons.append(f"author @{author} is not on the trusted list")
    if policy.get("circuitBreaker", {}).get("tightened"):
        required += 1
        reasons.append("circuit breaker tightened: revert share over the limit")
    if policy["needsHumanLabel"] in labels and required < 1:
        required = 1
        reasons.append(f"labeled {policy['needsHumanLabel']}")
    return tier, required, reasons


def count_approvals(reviews, author, head_sha):
    """Human logins whose latest review approves the head commit, and blockers."""
    latest = {}
    for r in reviews:
        user = r.get("user")
        if is_agent(user) or user["login"] == author:
            continue
        if r["state"] in ("COMMENTED", "PENDING"):
            continue
        latest[user["login"]] = r
    approvers = [u for u, r in latest.items() if r["state"] == "APPROVED" and r["commit_id"] == head_sha]
    blockers = [u for u, r in latest.items() if r["state"] == "CHANGES_REQUESTED"]
    return approvers, blockers


def evaluate(pr, files, reviews, policy):
    """Return (ok, markdown lines) for a PR."""
    author = pr["user"]["login"]
    agent = is_agent(pr["user"])
    labels = [l["name"] for l in pr.get("labels", [])]
    tier, required, reasons = classify(files, author, labels, policy, agent)
    approvers, blockers = count_approvals(reviews, author, pr["head"]["sha"])
    ok = len(approvers) >= required and not blockers
    if agent:
        director = directed_by(pr.get("body"))
        if not director:
            ok = False
            reasons.append("agent-authored PR: add `Directed by: @login` to the PR body")
        elif director not in approvers:
            ok = False
            reasons.append(f"agent-authored PR: @{director}, who directed it, must approve")
    lines = [
        f"### Review risk: {tier}",
        "",
        f"Human approvals on `{pr['head']['sha'][:7]}`: {len(approvers)}/{required}"
        + (f" ({', '.join('@' + a for a in approvers)})" if approvers else ""),
    ]
    if blockers:
        lines.append(f"Changes requested by: {', '.join('@' + b for b in blockers)}")
    lines += [""] + [f"- {r}" for r in reasons]
    return ok, lines


def gh_list(path):
    out = subprocess.run(
        ["gh", "api", "--paginate", "--slurp", path], check=True, capture_output=True, text=True
    ).stdout
    return [item for page in json.loads(out) for item in page]


def main():
    repo, number = os.environ.get("GITHUB_REPOSITORY"), os.environ.get("PR_NUMBER")
    if not repo or not number:
        sys.exit("GITHUB_REPOSITORY and PR_NUMBER are required")
    policy = json.loads((ROOT / ".github/review-policy.json").read_text())
    pr = json.loads(
        subprocess.run(
            ["gh", "api", f"repos/{repo}/pulls/{number}"], check=True, capture_output=True, text=True
        ).stdout
    )
    files = []
    for f in gh_list(f"repos/{repo}/pulls/{number}/files?per_page=100"):
        files.append(f["filename"])
        if f.get("previous_filename"):
            files.append(f["previous_filename"])
    reviews = gh_list(f"repos/{repo}/pulls/{number}/reviews?per_page=100")
    ok, lines = evaluate(pr, files, reviews, policy)
    text = "\n".join(lines)
    print(text)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as fh:
            fh.write(text + "\n")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
