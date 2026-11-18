"""Exercise the release gate with real Git repositories and SSH signatures."""

import os
import re
import shlex
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from release_tag import ReleaseTagError, verify_release_tag  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]


class CheckedInMaintainerKey(unittest.TestCase):
    def test_enrolled_key_has_git_signer_format_and_documented_fingerprint(self):
        self.assert_documented_signers(
            ROOT / ".github/release/allowed_signers", (ROOT / "RELEASE.md").read_text(),
        )

    def test_additional_documented_maintainer_can_be_enrolled(self):
        with tempfile.TemporaryDirectory(prefix="release-enrollment-") as directory:
            key = Path(directory) / "another-maintainer"
            subprocess.run(
                ["ssh-keygen", "-q", "-t", "ecdsa", "-b", "256", "-N", "", "-f", str(key)],
                check=True,
            )
            fingerprint = subprocess.check_output(
                ["ssh-keygen", "-l", "-f", str(key) + ".pub"], text=True,
            ).split()[1]
            existing = (ROOT / ".github/release/allowed_signers").read_text()
            documentation = (ROOT / "RELEASE.md").read_text()
            entry = f'another-maintainer namespaces="git" {key.with_suffix(".pub").read_text()}'
            signers = Path(directory) / "allowed_signers"
            signers.write_text(existing + "\n" + entry)
            self.assert_documented_signers(signers, documentation + f"\nfingerprint `{fingerprint}`")
            for label, additional, docs in [
                ("undocumented key", entry, documentation),
                ("missing namespace", entry.replace('namespaces="git" ', ''),
                 documentation + f"\nfingerprint `{fingerprint}`"),
                ("wrong namespace", entry.replace('namespaces="git"', 'namespaces="file"'),
                 documentation + f"\nfingerprint `{fingerprint}`"),
                ("malformed entry", entry.replace('namespaces="git"', 'invalid-option'),
                 documentation + f"\nfingerprint `{fingerprint}`"),
                ("invalid key", entry.replace(key.with_suffix(".pub").read_text().split()[1], "INVALID"),
                 documentation + f"\nfingerprint `{fingerprint}`"),
            ]:
                with self.subTest(label=label):
                    signers.write_text(existing + "\n" + additional)
                    with self.assertRaises((AssertionError, subprocess.CalledProcessError)):
                        self.assert_documented_signers(signers, docs)

    def assert_documented_signers(self, signers, documentation):
        entries = [
            line for line in signers.read_text().splitlines()
            if line.strip() and not line.lstrip().startswith("#")
        ]
        self.assertTrue(entries, "Enroll at least one maintainer signing key")
        documented = set(re.findall(r"`(SHA256:[^`]+)`", documentation))
        for entry in entries:
            fields = shlex.split(entry)
            self.assertGreaterEqual(len(fields), 3, "The signer must include a principal and public key")
            self.assertIn("namespaces=git", fields[1].split(","),
                          "Restrict each enrolled maintainer key to Git signatures")
            key_index = 2
            self.assertGreaterEqual(len(fields), key_index + 2, "The signer must include public-key data")
            with tempfile.TemporaryDirectory(prefix="release-signer-entry-") as directory:
                isolated = Path(directory) / "allowed_signers"
                isolated.write_text(entry + "\n")
                principal = subprocess.run(
                    ["ssh-keygen", "-Y", "match-principals", "-I", fields[0].split(",")[0],
                     "-f", str(isolated)], capture_output=True, text=True, check=True,
                )
                self.assertTrue(principal.stdout.strip(), "OpenSSH must recognize the signer entry")
            fingerprint = subprocess.run(
                ["ssh-keygen", "-l", "-E", "sha256", "-f", "-"],
                input=" ".join(fields[key_index:key_index + 2]) + "\n",
                capture_output=True, text=True, check=True,
            ).stdout.split()[1]
            self.assertIn(fingerprint, documented, "Document each enrolled maintainer's fingerprint")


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

    def test_pushed_signed_annotated_tag_accepts_event_commit_and_emits_outputs(self):
        self.sign()
        remote_work = tempfile.TemporaryDirectory(prefix="release-test-remote-")
        self.addCleanup(remote_work.cleanup)
        remote = Path(remote_work.name) / "remote.git"
        subprocess.run(
            ["git", "init", "--bare", "--initial-branch=main", str(remote)],
            check=True, capture_output=True, text=True,
        )
        self.git("remote", "add", "origin", str(remote))
        self.git("push", "origin", "main", "refs/tags/v0.1.0")
        checkout = Path(remote_work.name) / "trusted-checkout"
        subprocess.run(
            ["git", "clone", "--branch", "main", str(remote), str(checkout)],
            check=True, capture_output=True, text=True,
        )
        commit = self.git("rev-parse", "refs/tags/v0.1.0^{commit}")
        self.assertNotEqual(commit, self.git("rev-parse", "refs/tags/v0.1.0"))
        result = subprocess.run(
            [sys.executable, str(ROOT / "scripts/release_tag.py"), "v0.1.0", commit],
            cwd=checkout, capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), [f"commit={commit}", "version=0.1.0"])

    def test_documented_signing_command_works_without_an_ssh_agent(self):
        example = re.search(
            r'git -c gpg.format=ssh -c user.signingkey=\S+ \\\n\s+tag -s vX.Y.Z "\$sha" -m "vX.Y.Z"',
            (ROOT / "RELEASE.md").read_text(),
        )
        self.assertIsNotNone(example, "Release documentation must contain the signing command")
        command = shlex.split(example[0].replace("\\\n", ""))
        for i, arg in enumerate(command):
            if arg.startswith("user.signingkey="):
                self.assertFalse(arg.endswith(".pub"), "Document the private signing key path")
                fixture = self.trusted.with_suffix(".pub") if arg.endswith(".pub") else self.trusted
                command[i] = f"user.signingkey={fixture}"
            elif arg == "vX.Y.Z":
                command[i] = "v0.1.0"
            elif arg == "$sha":
                command[i] = self.git("rev-parse", "HEAD")
        env = dict(os.environ)
        env.pop("SSH_AUTH_SOCK", None)
        result = subprocess.run(command, cwd=self.repo, env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(verify_release_tag(self.repo, "v0.1.0")["version"], "0.1.0")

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

    def test_rejects_unresolvable_push_event_revision(self):
        self.sign()
        with self.assertRaisesRegex(ReleaseTagError, "Cannot resolve the push event's release revision"):
            verify_release_tag(self.repo, "v0.1.0", "0" * 40)

    def test_rejects_replacement_tag_object_even_when_the_commit_matches(self):
        self.sign()
        original = self.git("rev-parse", "refs/tags/v0.1.0")
        self.git(
            "-c", "gpg.format=ssh", "-c", f"user.signingkey={self.trusted}",
            "tag", "-f", "-s", "v0.1.0", "-m", "replacement signed message",
        )
        with self.assertRaisesRegex(ReleaseTagError, "event"):
            verify_release_tag(self.repo, "v0.1.0", original)

    def test_rejects_push_event_naming_a_different_commit(self):
        # The tag signs the first commit; the push event names a *different*,
        # fully resolvable commit. This pins the `event_commit != commit` half
        # of the guard: a tag moved onto another commit (event still naming the
        # old one) must be refused, not silently accepted.
        self.sign()
        tagged_commit = self.git("rev-parse", "refs/tags/v0.1.0^{commit}")
        (self.repo / "later.txt").write_text("a second commit advances main\n")
        self.commit()
        other_commit = self.git("rev-parse", "HEAD")
        self.assertNotEqual(other_commit, tagged_commit)
        with self.assertRaisesRegex(ReleaseTagError, "differs from the push event"):
            verify_release_tag(self.repo, "v0.1.0", other_commit)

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
        for version in ("0.0.0", "0.0.0-rc.1"):
            with self.subTest(version=version):
                self.manifest(version)
                (self.repo / f".changes/v{version}.md").write_text(f"## [{version}]\n")
                self.commit()
                self.sign(f"v{version}")
                with self.assertRaisesRegex(ReleaseTagError, "placeholder"):
                    verify_release_tag(self.repo, f"v{version}")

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

    def test_older_tag_uses_its_manifest_after_main_advances(self):
        self.sign()
        tagged_commit = self.git("rev-parse", "HEAD")
        self.manifest("0.2.0")
        self.commit()
        self.assertNotEqual(tagged_commit, self.git("rev-parse", "HEAD"))
        self.assertEqual(
            verify_release_tag(self.repo, "v0.1.0"),
            {"commit": tagged_commit, "version": "0.1.0"},
        )

    def test_main_manifest_cannot_rescue_a_mismatched_tag(self):
        self.manifest("0.2.0")
        self.commit()
        self.sign()
        self.manifest("0.1.0")
        self.commit()
        with self.assertRaisesRegex(ReleaseTagError, "version"):
            verify_release_tag(self.repo, "v0.1.0")

    def test_older_tag_keeps_notes_removed_from_main(self):
        self.sign()
        (self.repo / ".changes/v0.1.0.md").unlink()
        self.commit()
        self.assertEqual(verify_release_tag(self.repo, "v0.1.0")["version"], "0.1.0")

    def test_main_notes_cannot_rescue_a_tag_without_notes(self):
        notes = self.repo / ".changes/v0.1.0.md"
        notes.unlink()
        self.commit()
        self.sign()
        notes.write_text("Notes added only after the tag\n")
        self.commit()
        with self.assertRaisesRegex(ReleaseTagError, "release notes"):
            verify_release_tag(self.repo, "v0.1.0")

    def test_main_trust_list_revokes_a_key_trusted_by_the_tag(self):
        self.sign()
        (self.repo / ".github/release/allowed_signers").write_text(
            'test-maintainer namespaces="git" ' + self.unknown.with_suffix(".pub").read_text()
        )
        self.commit()
        with self.assertRaisesRegex(ReleaseTagError, "signature"):
            verify_release_tag(self.repo, "v0.1.0")

    def test_main_trust_list_accepts_a_key_not_trusted_by_the_tag(self):
        self.sign(key=self.unknown)
        (self.repo / ".github/release/allowed_signers").write_text(
            'test-maintainer namespaces="git" ' + self.unknown.with_suffix(".pub").read_text()
        )
        self.commit()
        self.assertEqual(verify_release_tag(self.repo, "v0.1.0")["version"], "0.1.0")

    def test_rejects_invalid_semver_names(self):
        for tag in ("v1", "v01.2.3", "v1.2.3-01", "v1.2.3/other", "--help"):
            with self.subTest(tag=tag), self.assertRaisesRegex(ReleaseTagError, "version"):
                verify_release_tag(self.repo, tag)


if __name__ == "__main__":
    unittest.main()
