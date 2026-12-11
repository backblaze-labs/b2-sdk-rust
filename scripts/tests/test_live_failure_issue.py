import json
import os
import re
import textwrap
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

class LiveCoverageContractTest(unittest.TestCase):
    def test_capability_dependent_groups_are_explicitly_deferred(self):
        source = (ROOT / "tests/live_b2.rs").read_text()
        self.assertTrue("#235 Round B" in source, "live test tracking note is missing")
        for group in ("application-key", "object-lock/retention", "notification-rule"):
            with self.subTest(group=group):
                self.assertIn(group, source)
        self.assertIn("live-tests key", source)

    def test_live_workflow_reports_multipart_coverage(self):
        workflow = (ROOT / ".github/workflows/live.yml").read_text()
        live_step = workflow.split("id: live", 1)[1].split("- name:", 1)[0]
        report_step = workflow.split("- name: Report live test results", 1)[1]
        self.assertIn("The required live B2 integration tests did not pass.", live_step)
        self.assertIn("SSE-C re-key and large-file upload/copy/finish", report_step)

    def test_testing_guide_names_covered_and_deferred_groups(self):
        guide = (ROOT / "docs/testing.md").read_text().split("## Live B2 tests", 1)[1]
        self.assertIn("SSE-C re-key", guide)
        self.assertIn("large-file upload and copy/finish", guide)
        self.assertTrue("#235 Round B" in guide, "testing guide tracking note is missing")
        for group in ("application-key", "object-lock/retention", "notification-rule"):
            with self.subTest(group=group):
                self.assertIn(group, guide)
        self.assertIn("live-tests key", guide)

class LiveSweepTest(unittest.TestCase):
    def setUp(self):
        self.workflow = (ROOT / ".github/workflows/live.yml").read_text()

    def sweep_command(self, run_line):
        anchor = re.fullmatch(r"run: \*(\w+)", run_line)
        self.assertIsNotNone(anchor, run_line)
        script = re.search(
            rf"^        run: &{anchor[1]} \|\n((?:^          .*\n)+)",
            self.workflow,
            re.MULTILINE,
        )
        self.assertIsNotNone(script, run_line)
        return ["bash", "-eo", "pipefail", "-c", textwrap.dedent(script[1])]

    def run_sweep(self, succeed_at, run_line, *, passed=1):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fake = root / "fake"
            fake.write_text("""#!/bin/bash
read -r count < "$COUNT"
count=$((count+1))
echo "$count" > "$COUNT"
if [[ "$count" -lt "$SUCCEED_AT" ]]; then exit 1; fi
echo "test result: ok. $PASSED passed; 0 failed; 0 ignored;"
""")
            fake.chmod(0o755)
            (root / "count").write_text("0")
            (root / "deadlines").touch()
            timeout = root / "timeout"
            timeout.write_text('#!/bin/bash\necho "$1" >> "$DEADLINES"\nshift\nexec "$@"\n')
            timeout.chmod(0o755)
            env = os.environ | {
                "PATH": str(root) + ":" + os.environ["PATH"],
                "COUNT": str(root / "count"),
                "DEADLINES": str(root / "deadlines"),
                "SUCCEED_AT": str(succeed_at),
                "PASSED": str(passed),
                "LIVE_TEST_BIN": str(fake),
                "RUNNER_TEMP": str(root),
            }
            result = subprocess.run(self.sweep_command(run_line), env=env, capture_output=True, timeout=30)
            return (
                result.returncode,
                int((root / "count").read_text()),
                (root / "deadlines").read_text().splitlines(),
            )

    def post_sweep(self):
        section = self.workflow.split("id: post", 1)[1].split("- name:", 1)[0]
        self.assertIn("if: ${{ always()", section)
        return next(line.strip() for line in section.splitlines() if line.startswith("        run:"))

    def test_post_sweep_recovers_once(self):
        result, attempts, _ = self.run_sweep(2, self.post_sweep())
        self.assertEqual((result, attempts), (0, 2))

    def test_post_sweep_fails_after_three_attempts(self):
        result, attempts, _ = self.run_sweep(4, self.post_sweep())
        self.assertNotEqual(result, 0)
        self.assertEqual(attempts, 3)

    def test_post_sweep_rejects_a_run_that_selected_no_tests(self):
        result, attempts, _ = self.run_sweep(1, self.post_sweep(), passed=0)
        self.assertNotEqual(result, 0)
        self.assertEqual(attempts, 3)

    def test_job_timeout_leaves_time_for_post_sweep(self):
        pre = self.workflow.split("id: pre", 1)[1].split("- name:", 1)[0]
        post = self.post_sweep()
        pre_run = next(line.strip() for line in pre.splitlines() if line.startswith("        run:"))
        self.assertEqual(pre_run, f"run: &{post.removeprefix('run: *')} |")
        _, _, deadlines = self.run_sweep(4, post)
        sweep_minutes = sum(int(deadline.removesuffix("m")) for deadline in deadlines)
        live_minutes = int(re.search(r'timeout (\d+)m "\$LIVE_TEST_BIN" --ignored --skip', self.workflow)[1])
        job_minutes = int(re.search(r"^    timeout-minutes: (\d+)$", self.workflow, re.MULTILINE)[1])
        build = self.workflow.split("id: build", 1)[1].split("- name:", 1)[0]
        build_timeout = re.search(r"timeout-minutes: (\d+)", build)
        self.assertIsNotNone(build_timeout)
        build_minutes = int(build_timeout[1])
        overhead_minutes = 7
        self.assertGreaterEqual(
            job_minutes, 2 * sweep_minutes + live_minutes + build_minutes + overhead_minutes + 5
        )


if __name__ == "__main__":
    unittest.main()
