"""Check that the coverage workflow fails closed and publishes diagnostics."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest


WORKFLOW = (Path(__file__).resolve().parents[2] / ".github/workflows/ci.yml").read_text()
REPORT_STEP = WORKFLOW.split("      - name: Generate per-file report\n", 1)[1].split(
    "      - name: Upload coverage report\n", 1
)[0]
REPORT_SCRIPT = "\n".join(line[10:] for line in REPORT_STEP.split("        run: |\n", 1)[1].splitlines())


class CoverageWorkflowTests(unittest.TestCase):
    def run_report(self, profile, coverage_status=0):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "src").mkdir()
            (root / "src/example.rs").touch()
            if profile is not None:
                target = root / "target/llvm-cov-target"
                target.mkdir(parents=True)
                (target / "test.profraw").write_bytes(profile)
            cargo = root / "cargo"
            cargo.write_text(
                '#!/bin/bash\n'
                'test "$1 $2" = "llvm-cov report" || exit 99\n'
                'test "$3" = "--ignore-filename-regex" || exit 99\n'
                "test \"$4\" = '(_tests|/tests)\\.rs$' || exit 99\n"
                'case " $* " in\n'
                '  *" --html "*) mkdir -p coverage/html; touch coverage/html/index.html ;;\n'
                '  *" --fail-under-lines 94 --show-missing-lines "*)\n'
                '    echo "example.rs: line 10"; exit "$COVERAGE_STATUS" ;;\n'
                '  *) exit 99 ;;\n'
                'esac\n'
            )
            cargo.chmod(0o755)
            summary = root / "job-summary"
            result = subprocess.run(
                ["bash", "-e", "-o", "pipefail", "-c", REPORT_SCRIPT],
                cwd=root,
                env={
                    **os.environ,
                    "PATH": f"{root}{os.pathsep}{os.environ['PATH']}",
                    "GITHUB_STEP_SUMMARY": str(summary),
                    "COVERAGE_STATUS": str(coverage_status),
                },
                capture_output=True,
                text=True,
            )
            self.assertTrue(summary.is_file(), result.stderr)
            report = root / "coverage/summary.txt"
            self.assertTrue(report.is_file(), result.stderr)
            html_exists = (root / "coverage/html/index.html").is_file()
            return result, summary.read_text(), report.read_text(), html_exists

    def test_missing_and_empty_profiles_fail_with_explanation(self):
        for profile in (None, b""):
            with self.subTest(profile=profile):
                result, summary, report, html_exists = self.run_report(profile)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn("No nonempty coverage profiles", summary)
                self.assertIn("No nonempty coverage profiles", report)
                self.assertFalse(html_exists)

    def test_under_threshold_fails_and_keeps_both_reports(self):
        result, summary, report, html_exists = self.run_report(b"profile", coverage_status=1)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("example.rs: line 10", summary)
        self.assertIn("example.rs: line 10", report)
        self.assertTrue(html_exists)

    def test_at_threshold_succeeds(self):
        result, _, _, html_exists = self.run_report(b"profile")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(html_exists)

    def test_coverage_job_propagates_failures_and_uploads_reports(self):
        coverage = WORKFLOW.split("\n  coverage:\n", 1)[1]
        self.assertNotIn("continue-on-error", coverage)
        self.assertIn("if: ${{ always() }}", REPORT_STEP)
        self.assertRegex(coverage, r"- name: Upload coverage report\n\s+if: \$\{\{ always\(\) \}\}")


if __name__ == "__main__":
    unittest.main()
