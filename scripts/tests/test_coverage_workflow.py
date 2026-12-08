"""Keep the informational coverage report available after test failures."""

import os
import pathlib
import re
import subprocess
import tempfile
import unittest


class CoverageWorkflowTests(unittest.TestCase):
    def test_no_profiles_produces_explanation(self):
        workflow = (pathlib.Path(__file__).resolve().parents[2] / ".github/workflows/ci.yml").read_text()
        block = workflow.split("      - name: Generate per-file report\n", 1)[1].split("      - name: Upload coverage report\n", 1)[0]
        script = block.split("        run: |\n", 1)[1]
        script = "\n".join(line[10:] for line in script.splitlines())
        with tempfile.TemporaryDirectory() as directory:
            summary = pathlib.Path(directory) / "job-summary"
            source = pathlib.Path(directory) / "src/example.rs"
            source.parent.mkdir()
            source.touch()
            subprocess.run(["bash", "-e", "-c", script], cwd=directory, env={**os.environ, "GITHUB_STEP_SUMMARY": str(summary)}, check=True)
            report = pathlib.Path(directory) / "coverage/summary.txt"
            self.assertIn("No coverage profiles", report.read_text())
            self.assertIn("No coverage profiles", summary.read_text())
            self.assertIn("src/example.rs: unavailable", report.read_text())
            self.assertIn("src/example.rs: unavailable", summary.read_text())

    def test_report_runs_after_test_failure(self):
        workflow = (pathlib.Path(__file__).resolve().parents[2] / ".github/workflows/ci.yml").read_text()
        self.assertRegex(
            workflow,
            re.compile(r"- name: Generate per-file report\n\s+if: \$\{\{ always\(\) \}\}"),
        )


if __name__ == "__main__":
    unittest.main()
