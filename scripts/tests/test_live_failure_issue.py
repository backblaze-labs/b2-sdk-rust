import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/live-failure-issue.sh"


class LiveFailureIssueTest(unittest.TestCase):
    def test_failure_creates_or_updates_one_bot_issue(self):
        workflow = (ROOT / ".github/workflows/live.yml").read_text()
        self.assertIn("needs: test-live", workflow)
        self.assertIn("needs.test-live.result == 'failure'", workflow)
        self.assertIn("github.ref == 'refs/heads/main'", workflow)
        self.assertIn('bash scripts/live-failure-issue.sh "$LIVE_RESULT" "$RUN_URL"', workflow)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            gh = root / "gh"
            gh.write_text('#!/bin/bash\nif [[ "$1" == api ]]; then cat "$PAGES"; else printf "%s\\n" "$*" >> "$CALLS"; fi\n')
            gh.chmod(0o755)
            env = os.environ | {
                "PATH": str(root) + ":" + os.environ["PATH"],
                "GH_REPO": "example/repo",
                "PAGES": str(root / "pages"),
                "CALLS": str(root / "calls"),
            }
            for existing, action in [(False, "issue create"), (True, "issue comment 17")]:
                issue = {"number": 17, "title": "Live integration tests are failing on main",
                         "user": {"login": "github-actions[bot]"}}
                (root / "pages").write_text(json.dumps([issue] if existing else []))
                (root / "calls").write_text("")
                subprocess.run(["bash", str(SCRIPT), "failure", "https://example.test/run"], env=env, check=True)
                calls = (root / "calls").read_text().splitlines()
                self.assertEqual(len(calls), 1)
                self.assertTrue(calls[0].startswith(action), calls)

    def test_post_sweep_recovers_once_and_is_bounded(self):
        workflow = (ROOT / ".github/workflows/live.yml").read_text()
        section = workflow.split("- name: Remove test buckets and verify cleanup", 1)[1].split("- name: Report live test results", 1)[0]
        self.assertIn('bash scripts/live-sweep.sh', section)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fake = root / "fake"
            fake.write_text('#!/bin/bash\ncount=$(cat "$COUNT")\ncount=$((count+1))\necho "$count" > "$COUNT"\nif [[ "$count" -lt 2 ]]; then exit 1; fi\necho "test result: ok. 1 passed; 0 failed; 0 ignored;"\n')
            fake.chmod(0o755)
            (root / "count").write_text("0")
            timeout = root / "timeout"
            timeout.write_text('#!/bin/bash\nshift\nexec "$@"\n')
            timeout.chmod(0o755)
            env = os.environ | {"PATH": str(root) + ":" + os.environ["PATH"], "COUNT": str(root / "count"),
                                "LIVE_TEST_BIN": str(fake), "RUNNER_TEMP": str(root)}
            subprocess.run(["bash", str(ROOT / "scripts/live-sweep.sh")], env=env, check=True)
            self.assertEqual((root / "count").read_text().strip(), "2")


if __name__ == "__main__":
    unittest.main()
