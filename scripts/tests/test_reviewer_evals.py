import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from reviewer_evals import grade, parse_findings  # noqa: E402

BUG = {"kind": "bug", "expected": [{"path": "src/a.rs", "line": 40, "tolerance": 3, "class": "x"}]}


class Grade(unittest.TestCase):
    def test_bug_case_needs_an_important_finding_near_the_line(self):
        self.assertTrue(grade(BUG, [{"severity": "Important", "path": "src/a.rs", "line": 42}])[0])
        self.assertFalse(grade(BUG, [{"severity": "Important", "path": "src/a.rs", "line": 50}])[0])
        self.assertFalse(grade(BUG, [{"severity": "Nit", "path": "src/a.rs", "line": 40}])[0])
        self.assertFalse(grade(BUG, [{"severity": "Important", "path": "src/b.rs", "line": 40}])[0])

    def test_clean_case_fails_on_any_important(self):
        clean = {"kind": "clean"}
        self.assertTrue(grade(clean, [{"severity": "Nit", "path": "x", "line": 1}])[0])
        self.assertFalse(grade(clean, [{"severity": "Important", "path": "x", "line": 1}])[0])

    def test_parse_findings(self):
        self.assertEqual(parse_findings('```json\n{"findings": [{"line": 1}]}\n```'), [{"line": 1}])
        self.assertEqual(parse_findings("no json here"), [])
        self.assertEqual(parse_findings("{not json}"), [])


if __name__ == "__main__":
    unittest.main()
