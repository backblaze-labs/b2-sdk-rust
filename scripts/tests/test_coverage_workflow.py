"""Keep the informational coverage report available after test failures."""

import pathlib
import re
import unittest


class CoverageWorkflowTests(unittest.TestCase):
    def test_report_runs_after_test_failure(self):
        workflow = (pathlib.Path(__file__).resolve().parents[2] / ".github/workflows/ci.yml").read_text()
        self.assertRegex(
            workflow,
            re.compile(r"- name: Generate per-file report\n\s+if: \$\{\{ always\(\) \}\}"),
        )


if __name__ == "__main__":
    unittest.main()
