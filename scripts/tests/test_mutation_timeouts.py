"""The mutation gate accepts a mutant's test timeout, but no other failure."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "mutation-result.py"
ROOT = SCRIPT.parents[1]


def outcome(scenario, summary, phase="Test", status="Success"):
    return {
        "scenario": scenario,
        "summary": summary,
        "phase_results": [{"phase": phase, "process_status": status}],
    }


class MutationTimeouts(unittest.TestCase):
    def check_result(self, code, outcomes, expected):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "outcomes.json"
            path.write_text(json.dumps(outcomes))
            result = subprocess.run(
                [sys.executable, str(SCRIPT), str(code), str(path)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, expected, result.stdout + result.stderr)

    def test_test_phase_timeout_is_caught(self):
        self.check_result(3, {
            "missed": 0, "timeout": 1, "success": 0,
            "outcomes": [
                outcome("Baseline", "Success"),
                outcome({"Mutant": {}}, "Timeout", "Test", "Timeout"),
            ],
        }, 0)

    def test_missed_mutant_still_fails_when_another_times_out(self):
        self.check_result(3, {
            "missed": 1, "timeout": 1, "success": 0,
            "outcomes": [
                outcome("Baseline", "Success"),
                outcome({"Mutant": {}}, "MissedMutant"),
                outcome({"Mutant": {}}, "Timeout", "Test", "Timeout"),
            ],
        }, 3)

    def test_build_timeout_and_failed_baseline_still_fail(self):
        self.check_result(3, {
            "missed": 0, "timeout": 1, "success": 0,
            "outcomes": [
                outcome("Baseline", "Success"),
                outcome({"Mutant": {}}, "Timeout", "Build", "Timeout"),
            ],
        }, 3)
        self.check_result(3, {
            "missed": 0, "timeout": 1, "success": 0,
            "outcomes": [
                outcome("Baseline", "Failure"),
                outcome({"Mutant": {}}, "Timeout", "Test", "Timeout"),
            ],
        }, 3)

    def test_unclassified_failure_is_not_hidden_by_a_timeout(self):
        self.check_result(3, {
            "missed": 0, "timeout": 1, "success": 0,
            "outcomes": [
                outcome("Baseline", "Success"),
                outcome({"Mutant": {}}, "Failure"),
                outcome({"Mutant": {}}, "Timeout", "Test", "Timeout"),
            ],
        }, 3)

    def test_cargo_mutants_failure_codes_are_preserved(self):
        self.check_result(2, {}, 2)
        self.check_result(4, {}, 4)
        self.check_result(0, {}, 0)

    def test_linux_only_equivalence_is_not_excluded_on_macos(self):
        config = (ROOT / ".cargo/mutants.toml").read_text()
        workflow = (ROOT / ".github/workflows/mutations.yml").read_text()
        self.assertNotIn("store\\.rs:[0-9]+:[0-9]+", config)
        linux = workflow.index('if [[ "$RUNNER_OS" == Linux ]]')
        macos = workflow.index('if [[ "$RUNNER_OS" == macOS ]]')
        self.assertLess(linux, macos)
        self.assertIn("store\\.rs:[0-9]+:[0-9]+", workflow[linux:macos])

    def test_workflow_checks_mutation_result_without_masking_other_failures(self):
        workflow = (ROOT / ".github/workflows/mutations.yml").read_text()
        self.assertIn("scripts/mutation-result.py", workflow)
        self.assertIn("mutants.out/outcomes.json", workflow)


if __name__ == "__main__":
    unittest.main()
