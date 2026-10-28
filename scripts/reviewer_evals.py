#!/usr/bin/env python3
"""Score the automated reviewer on known bug and clean PRs (see evals/reviewer/README.md).

    python3 scripts/reviewer_evals.py [--check-baseline]

For each evals/reviewer/cases/*.json, checks out the case's `head` in a temporary
worktree, copies in the reviewer configuration under test (REVIEW.md, AGENTS.md,
CLAUDE.md), runs `claude -p` on the `base..head` diff with the reviewer contract,
and grades the findings. With --check-baseline, exits 1 if the score is below
evals/reviewer/baseline.json. Needs git and the claude CLI with ANTHROPIC_API_KEY.
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CASES = ROOT / "evals/reviewer/cases"
CONFIG = ["REVIEW.md", "AGENTS.md", "CLAUDE.md"]
PROMPT = """You are the automated reviewer described in REVIEW.md. Read REVIEW.md and AGENTS.md,
then review the change `git diff {base}..HEAD` against the whole repository, following the AI
reviewer contract. Do not edit files. Reply with JSON only, no prose:
{{"findings": [{{"severity": "Important|Nit|Pre-existing", "path": "...", "line": 0, "summary": "..."}}]}}"""


def grade(case, findings):
    """Return (passed, detail) for one case and the reviewer's findings."""
    important = [f for f in findings if str(f.get("severity", "")).lower() == "important"]
    if case["kind"] == "clean":
        return not important, f"{len(important)} Important finding(s) on a clean change"
    missed = []
    for exp in case["expected"]:
        tol = exp.get("tolerance", 5)
        hit = any(
            f.get("path") == exp["path"] and abs(int(f.get("line") or 0) - exp["line"]) <= tol
            for f in important
        )
        if not hit:
            missed.append(f"{exp['path']}:{exp['line']} ({exp.get('class', '')})")
    return not missed, "missed " + ", ".join(missed) if missed else "all expected findings reported"


def parse_findings(result_text):
    """Extract the findings list from the reviewer's reply (tolerates code fences)."""
    text = result_text.strip()
    start, end = text.find("{"), text.rfind("}")
    if start < 0 or end < start:
        return []
    try:
        return json.loads(text[start : end + 1]).get("findings", [])
    except json.JSONDecodeError:
        return []


def run_case(case):
    work = Path(tempfile.mkdtemp(prefix="reviewer-eval-"))
    run = work / "run"
    try:
        subprocess.run(["git", "-C", str(ROOT), "worktree", "add", "-q", "--detach", str(run), case["head"]], check=True)
        for name in CONFIG:
            if (ROOT / name).exists():
                shutil.copy(ROOT / name, run / name)
        shutil.rmtree(run / "evals", ignore_errors=True)  # the reviewer must not see the answers
        out = subprocess.run(
            ["claude", "-p", PROMPT.format(base=case["base"]), "--output-format", "json",
             "--allowedTools", "Read,Grep,Glob,Bash(git diff:*),Bash(git log:*)"],
            cwd=run, capture_output=True, text=True, timeout=1800,
        )
        result = json.loads(out.stdout or "{}")
        if result.get("is_error", True):
            return False, "the review run ended in an error"
        return grade(case, parse_findings(result.get("result", "")))
    finally:
        subprocess.run(["git", "-C", str(ROOT), "worktree", "remove", "--force", str(run)], check=False)
        shutil.rmtree(work, ignore_errors=True)


def main():
    cases = [json.loads(p.read_text()) for p in sorted(CASES.glob("*.json"))]
    if not cases:
        print("No reviewer eval cases yet; add them under evals/reviewer/cases/ (see README).")
        return 0
    passed = 0
    for case in cases:
        ok, detail = run_case(case)
        passed += ok
        print(f"{'PASS' if ok else 'FAIL'} {case['name']} ({case['kind']}): {detail}")
    score = passed / len(cases)
    line = f"Reviewer score: {passed}/{len(cases)} = {score:.2f}"
    print(line)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as fh:
            fh.write(line + "\n")
    if "--check-baseline" in sys.argv:
        baseline = json.loads((ROOT / "evals/reviewer/baseline.json").read_text())["score"]
        if score < baseline:
            print(f"Score {score:.2f} is below the baseline {baseline:.2f}: keep the reviewer change only if it scores higher.")
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
