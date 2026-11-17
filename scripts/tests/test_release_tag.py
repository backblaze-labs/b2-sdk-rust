"""Exercise the release gate with real Git repositories and SSH signatures."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from release_tag import ReleaseTagError, verify_release_tag  # noqa: E402


class ReleaseTags(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.keys = tempfile.TemporaryDirectory(prefix="release-test-keys-")
        cls.trusted = Path(cls.keys.name) / "trusted"
        cls.unknown = Path(cls.keys.name) / "unknown"
        for key in (cls.trusted, cls.unknown):
            subprocess.run(
                ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key)],
                check=True,
            )

    @classmethod
    def tearDownClass(cls):
        cls.keys.cleanup()

    def setUp(self):
        self.work = tempfile.TemporaryDirectory(prefix="release-test-repo-")
        self.addCleanup(self.work.cleanup)
        self.repo = Path(self.work.name)
        self.git("init", "--initial-branch=main")
        self.git("config", "user.name", "Test maintainer")
        self.git("config", "user.email", "maintainer@example.invalid")
        self.git("config", "commit.gpgsign", "false")
        self.git("config", "tag.gpgsign", "false")
        (self.repo / ".github/release").mkdir(parents=True)
        (self.repo / ".github/release/allowed_signers").write_text(
            'test-maintainer namespaces="git" ' + self.trusted.with_suffix(".pub").read_text()
        )
        (self.repo / ".changes").mkdir()
        (self.repo / ".changes/v0.1.0.md").write_text("## [0.1.0] - 2026-11-17\n")
        self.manifest("0.1.0")
        self.commit()

    def git(self, *args):
        return subprocess.run(
            ["git", *args], cwd=self.repo, check=True, capture_output=True, text=True
        ).stdout.strip()

    def manifest(self, version):
        (self.repo / "Cargo.toml").write_text(
            f'[package]\nname = "test-sdk"\nversion = "{version}"\npublish = false\n'
        )

    def commit(self, on_main=True):
        self.git("add", ".")
        self.git("commit", "-m", "test: prepare release fixture")
        if on_main:
            self.git("update-ref", "refs/remotes/origin/main", "HEAD")

    def sign(self, tag="v0.1.0", key=None):
        self.git(
            "-c", "gpg.format=ssh", "-c", f"user.signingkey={key or self.trusted}",
            "tag", "-s", tag, "-m", tag,
        )

    def test_trusted_signed_tag_returns_exact_commit_and_version(self):
        self.sign()
        result = verify_release_tag(self.repo, "v0.1.0", self.git("rev-parse", "v0.1.0"))
        self.assertEqual(result, {"commit": self.git("rev-parse", "HEAD"), "version": "0.1.0"})

    def test_rejects_lightweight_tag(self):
        self.git("tag", "v0.1.0")
        with self.assertRaisesRegex(ReleaseTagError, "annotated"):
            verify_release_tag(self.repo, "v0.1.0")

    def test_rejects_unsigned_annotated_tag(self):
        self.git("tag", "-a", "v0.1.0", "-m", "unsigned")
        with self.assertRaisesRegex(ReleaseTagError, "SSH signature"):
            verify_release_tag(self.repo, "v0.1.0")

    def test_rejects_unknown_signing_key(self):
        self.sign(key=self.unknown)
        with self.assertRaisesRegex(ReleaseTagError, "signature"):
            verify_release_tag(self.repo, "v0.1.0")

    def test_rejects_tampered_signed_message(self):
        self.sign()
        contents = self.git("cat-file", "tag", "refs/tags/v0.1.0")
        header, _, message = contents.partition("\n\n")
        tampered = header + "\n\nchanged release message\n" + message
        tag_object = subprocess.run(
            ["git", "hash-object", "-t", "tag", "-w", "--stdin"],
            cwd=self.repo, input=tampered, text=True, capture_output=True, check=True,
        ).stdout.strip()
        self.git("update-ref", "refs/tags/v0.1.0", tag_object)
        with self.assertRaisesRegex(ReleaseTagError, "signature"):
            verify_release_tag(self.repo, "v0.1.0")

    def test_rejects_tag_object_changed_after_push(self):
        self.sign()
        with self.assertRaisesRegex(ReleaseTagError, "event"):
            verify_release_tag(self.repo, "v0.1.0", "0" * 40)

    def test_rejects_signed_tag_aliased_under_another_name(self):
        self.sign()
        self.git("update-ref", "refs/tags/v0.2.0", "refs/tags/v0.1.0")
        with self.assertRaisesRegex(ReleaseTagError, "name"):
            verify_release_tag(self.repo, "v0.2.0")

    def test_rejects_commit_not_on_main(self):
        self.git("checkout", "-b", "unreviewed")
        (self.repo / "unreviewed.txt").write_text("not merged")
        self.commit(on_main=False)
        self.sign()
        with self.assertRaisesRegex(ReleaseTagError, "main"):
            verify_release_tag(self.repo, "v0.1.0")

    def test_rejects_tag_manifest_version_mismatch(self):
        self.sign("v0.2.0")
        with self.assertRaisesRegex(ReleaseTagError, "version"):
            verify_release_tag(self.repo, "v0.2.0")

    def test_rejects_placeholder_version(self):
        self.manifest("0.0.0")
        self.commit()
        self.sign("v0.0.0")
        with self.assertRaisesRegex(ReleaseTagError, "0.0.0"):
            verify_release_tag(self.repo, "v0.0.0")

    def test_rejects_missing_release_notes(self):
        (self.repo / ".changes/v0.1.0.md").unlink()
        self.commit()
        self.sign()
        with self.assertRaisesRegex(ReleaseTagError, "release notes"):
            verify_release_tag(self.repo, "v0.1.0")

    def test_accepts_prerelease(self):
        self.manifest("0.1.0-rc.1")
        (self.repo / ".changes/v0.1.0-rc.1.md").write_text("## [0.1.0-rc.1]\n")
        self.commit()
        self.sign("v0.1.0-rc.1")
        self.assertEqual(verify_release_tag(self.repo, "v0.1.0-rc.1")["version"], "0.1.0-rc.1")

    def test_rejects_invalid_semver_names(self):
        for tag in ("v1", "v01.2.3", "v1.2.3-01", "v1.2.3/other", "--help"):
            with self.subTest(tag=tag), self.assertRaisesRegex(ReleaseTagError, "version"):
                verify_release_tag(self.repo, tag)


if __name__ == "__main__":
    unittest.main()
