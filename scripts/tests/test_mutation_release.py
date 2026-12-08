"""A release needs a full mutation result for its own commit on main."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "require-mutation-run.sh"
SHA = "a" * 40


def run_record(**overrides):
    return dict({
        "headSha": SHA, "headBranch": "main", "event": "schedule",
        "conclusion": "success", "url": "https://example.invalid/runs/1",
    }, **overrides)


class MutationRelease(unittest.TestCase):
    def check_run(self, runs, expected_code):
        with tempfile.TemporaryDirectory() as tmp:
            gh = Path(tmp) / "gh"
            gh.write_text('#!/bin/sh\ncat "$RUNS"\n')
            gh.chmod(0o755)
            response = Path(tmp) / "runs.json"
            response.write_text(json.dumps(runs))
            result = subprocess.run(
                ["bash", str(SCRIPT), SHA], capture_output=True, text=True,
                env={**os.environ, "PATH": tmp + os.pathsep + os.environ["PATH"], "RUNS": str(response)},
            )
        self.assertEqual(result.returncode, expected_code, result.stdout + result.stderr)

    def test_accepts_full_run_for_candidate(self):
        for event in ("schedule", "workflow_dispatch", "push"):
            with self.subTest(event=event):
                self.check_run([run_record(event=event)], 0)

    def test_rejects_diff_only_stale_and_failed_runs(self):
        for runs in (
            [], [run_record(event="pull_request")], [run_record(event="merge_group")],
            [run_record(headSha="b" * 40)], [run_record(headBranch="topic")],
            [run_record(conclusion="failure"), run_record()],
        ):
            with self.subTest(runs=runs):
                self.check_run(runs, 1)
