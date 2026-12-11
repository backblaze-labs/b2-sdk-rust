"""Check changelog requirements against real Git pathspecs."""
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


class ChangelogPaths(unittest.TestCase):
    def check_change(self, path):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'Makefile').write_text((ROOT / 'Makefile').read_text())
            def git(*args):
                subprocess.run(['git', *args], cwd=root, check=True, capture_output=True)
            git('init', '-q')
            git('config', 'user.email', 'test@example.invalid')
            git('config', 'user.name', 'Test')
            git('add', 'Makefile')
            git('commit', '-qm', 'base')
            changed = root / path
            changed.parent.mkdir(parents=True, exist_ok=True)
            changed.write_text('// change\n')
            git('add', path)
            git('commit', '-qm', 'change')
            return subprocess.run(['make', 'changelog-check', 'BASE_REF=HEAD~1'], cwd=root, capture_output=True, text=True)

    def test_test_files_do_not_require_changelog(self):
        for path in ('src/secret_tests.rs', 'src/auth/token_tests.rs'):
            with self.subTest(path=path):
                result = self.check_change(path)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_library_files_still_require_changelog(self):
        result = self.check_change('src/auth/token.rs')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('No changelog entry', result.stdout + result.stderr)
