#!/usr/bin/env python3
"""Verify a release tag using the maintainer keys from the trusted main checkout."""

import argparse
import re
import subprocess
import sys
import tomllib
from pathlib import Path

VERSION_TAG = re.compile(
    r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    r"(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?"
)


class ReleaseTagError(ValueError):
    """The candidate does not satisfy the release policy."""


def git(repo, *args):
    """Run Git without a shell and preserve a failed gate's diagnostic."""
    try:
        return subprocess.run(
            ["git", *args], cwd=repo, check=True, capture_output=True, text=True
        ).stdout.strip()
    except subprocess.CalledProcessError as error:
        raise ReleaseTagError(error.stderr.strip() or "Git release check failed") from error


def verify_release_tag(repo, tag, expected_revision=None):
    """Return the immutable commit/version only after every release check passes."""
    repo = Path(repo).resolve()
    match = VERSION_TAG.fullmatch(tag)
    if not match or any(
        p.isdigit() and len(p) > 1 and p.startswith("0")
        for p in (match[4] or "").split(".")
    ):
        raise ReleaseTagError("Tag must be a v-prefixed semantic version")
    ref = f"refs/tags/{tag}"
    if git(repo, "cat-file", "-t", ref) != "tag":
        raise ReleaseTagError("Release requires an annotated, signed tag")
    tag_object = git(repo, "rev-parse", ref)
    commit = git(repo, "rev-parse", f"{tag_object}^{{commit}}")
    if expected_revision is not None:
        if not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", expected_revision):
            raise ReleaseTagError("Push event must contain a full Git object ID")
        try:
            event_commit = git(repo, "rev-parse", f"{expected_revision}^{{commit}}")
            event_type = git(repo, "cat-file", "-t", expected_revision)
        except ReleaseTagError as error:
            raise ReleaseTagError("Cannot resolve the push event's release revision") from error
        if event_commit != commit or (event_type == "tag" and expected_revision != tag_object):
            raise ReleaseTagError("Release target differs from the push event; refusing a moved tag")
    # All remaining checks use the captured object, even if its ref changes later.
    contents = git(repo, "cat-file", "tag", tag_object)
    header, _, body = contents.partition("\n\n")
    fields = dict(line.split(" ", 1) for line in header.splitlines())
    if fields.get("tag") != tag or fields.get("type") != "commit":
        raise ReleaseTagError("Signed tag name/target does not match the release ref")
    if "-----BEGIN SSH SIGNATURE-----" not in body:
        raise ReleaseTagError("Release tag must carry an SSH signature")
    signers = repo / ".github/release/allowed_signers"
    git(
        repo, "-c", f"gpg.ssh.allowedSignersFile={signers}",
        "verify-tag", "--", tag_object,
    )
    try:
        git(repo, "merge-base", "--is-ancestor", commit, "refs/remotes/origin/main")
    except ReleaseTagError as error:
        raise ReleaseTagError("Release commit must already be merged into origin/main") from error
    package = tomllib.loads(git(repo, "show", f"{commit}:Cargo.toml"))["package"]
    version = package["version"]
    if tag != f"v{version}":
        raise ReleaseTagError("Tag version does not match Cargo.toml on the tagged commit")
    if version.split("-", 1)[0] == "0.0.0":
        raise ReleaseTagError("Version 0.0.0 is a placeholder; a human must choose a release version")
    try:
        git(repo, "cat-file", "-e", f"{commit}:.changes/{tag}.md")
    except ReleaseTagError as error:
        raise ReleaseTagError(f"Missing generated release notes: .changes/{tag}.md") from error
    return {"commit": commit, "version": version}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tag")
    parser.add_argument("expected_revision", nargs="?")
    args = parser.parse_args()
    try:
        result = verify_release_tag(Path.cwd(), args.tag, args.expected_revision)
    except (ReleaseTagError, KeyError, tomllib.TOMLDecodeError) as error:
        sys.exit(f"Release blocked: {error}")
    print("Verified maintainer SSH signature, main ancestry, version and release notes.", file=sys.stderr)
    for key, value in result.items():
        print(f"{key}={value}")


if __name__ == "__main__":
    main()
