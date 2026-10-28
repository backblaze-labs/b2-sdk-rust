import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from review_metrics import breaker_tripped, measure, percentile, report  # noqa: E402


def user(login):
    return {"login": login, "__typename": "User"}


def bot(login):
    return {"login": login, "__typename": "Bot"}


class Metrics(unittest.TestCase):
    def test_percentile(self):
        self.assertIsNone(percentile([], 50))
        self.assertEqual(percentile([3, 1, 2], 50), 2)
        self.assertEqual(percentile(list(range(1, 11)), 95), 10)
        self.assertEqual(percentile([5], 95), 5)

    def test_measure_excludes_author_and_agents(self):
        pr = {
            "title": 'Revert "feat: x"',
            "createdAt": "2026-10-01T00:00:00Z",
            "author": user("author"),
            "reviews": {"nodes": [
                {"state": "COMMENTED", "submittedAt": "2026-10-01T01:00:00Z", "author": bot("claude")},
                {"state": "COMMENTED", "submittedAt": "2026-10-01T02:00:00Z", "author": user("author")},
                {"state": "APPROVED", "submittedAt": "2026-10-01T03:00:00Z", "author": user("alice")},
                {"state": "APPROVED", "submittedAt": "2026-10-01T04:00:00Z", "author": user("alice")},
                {"state": "APPROVED", "submittedAt": "2026-10-01T05:00:00Z", "author": bot("claude")},
            ]},
            "comments": {"nodes": [
                {"body": "x", "author": user("bob")},
                {"body": "y", "author": user("author")},
                {"body": "1 Important, 0 Nit, 0 Pre-existing", "author": bot("github-actions")},
                {"body": "No issues found.", "author": bot("github-actions")},
                {"body": "Security: no findings", "author": bot("github-actions")},
            ]},
            "reviewThreads": {"nodes": [
                {"comments": {"nodes": [{"body": "Important: ...", "author": bot("claude")},
                                        {"body": "Fixed in abc123", "author": user("author")}]}},
                {"comments": {"nodes": [{"body": "Nit: ...", "author": bot("claude")},
                                        {"body": "**Intentional**: see spec R2", "author": user("author")}]}},
                {"comments": {"nodes": [{"body": "Important: ...", "author": bot("claude")}]}},
                {"comments": {"nodes": [{"body": "why?", "author": user("alice")}]}},
            ]},
        }
        m = measure(pr)
        self.assertEqual(m["approvals"], 1)
        self.assertEqual(m["human_comments"], 2)
        self.assertEqual(m["wait_hours"], 3)
        self.assertEqual(m["ai_rounds"], 2)
        self.assertEqual(m["findings"], 3)
        self.assertEqual(m["responses"]["fixed"], 1)
        self.assertEqual(m["responses"]["intentional"], 1)
        self.assertTrue(m["revert"])

    def test_report_and_breaker(self):
        none = {"fixed": 0, "wrong": 0, "intentional": 0, "didn't matter": 0}
        row = {"approvals": 1, "human_comments": 0, "wait_hours": 2, "ai_rounds": 1,
               "findings": 2, "responses": dict(none, fixed=1), "revert": False}
        rows = [row, dict(row, wait_hours=None, ai_rounds=6, revert=True)]
        text = report(rows, 7)
        self.assertIn("last 7 days (2 merged PRs)", text)
        self.assertIn("(1 PRs) | 2.0 / 2.0", text)
        self.assertIn("5+ rounds: 1 (50.0%)", text)
        self.assertIn("reverts: 1 (50.0%)", text)
        self.assertIn("untagged 2", text)
        policy = {"circuitBreaker": {"revertShareMax": 0.05}}
        self.assertFalse(breaker_tripped(rows, policy))  # too few PRs to judge
        self.assertTrue(breaker_tripped(rows * 5, policy))
        self.assertFalse(breaker_tripped([row] * 20, policy))


if __name__ == "__main__":
    unittest.main()
