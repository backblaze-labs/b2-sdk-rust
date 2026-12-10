import pathlib
import unittest


class MainConcurrencyTests(unittest.TestCase):
    def test_main_push_workflows_use_unique_run_groups(self):
        workflows = pathlib.Path(__file__).resolve().parents[2] / ".github" / "workflows"
        for name in ("ci.yml", "standalone-simulator.yml", "security.yml", "codeql.yml", "zizmor.yml"):
            with self.subTest(workflow=name):
                content = (workflows / name).read_text()
                self.assertIn(
                    "group: ${{ github.workflow }}-${{ github.event_name }}-${{ github.event.pull_request.number || github.run_id }}",
                    content,
                )
                self.assertIn(
                    "cancel-in-progress: ${{ github.event_name == 'pull_request' }}",
                    content,
                )


if __name__ == "__main__":
    unittest.main()
