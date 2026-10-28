# Releasing the B2 SDK for Rust

A release is a `Version X.Y.Z` commit on `main`, a `vX.Y.Z` tag on that commit, and the same version
published to crates.io. The changelog is assembled from `.changes/unreleased` fragments with
[changie](https://changie.dev).

Publishing is a maintainer action. Agent sessions cannot run `cargo publish` (only `--dry-run`); a
`PreToolUse` hook in `.claude/hooks/publish-gate.sh` denies it.

## What a release commit contains

| File | Change | Done by |
| --- | --- | --- |
| `CHANGELOG.md` | New `## [X.Y.Z] - YYYY-MM-DD` section and its compare link | `changie batch` + `changie merge` |
| `Cargo.toml` | `version = "X.Y.Z"` | `changie merge` (replacement in `.changie.yaml`) |
| `Cargo.lock` | The crate's own version entry | `cargo check` after the merge |

The release commit goes through a PR like any other change, so CI and a code owner see it before it is
tagged.

## Versioning

Semantic versioning, following Cargo's rules. Before 1.0, a breaking change bumps the minor version.
changie picks the bump from the fragment kinds (`Added`, `Changed`, `Deprecated`, `Removed` → minor;
`Fixed`, `Security` → patch); pass an explicit version to `changie batch` to override it. `v1.0.0` is a
deliberate `changie batch v1.0.0`, never `auto`. Entries starting with `**Breaking:**` tell the release
manager what callers must change.

## Security and quality gate

A release is held while any solvable security or quality finding is open on the
[Security tab](https://github.com/backblaze-labs/b2-sdk-rust/security). `make release-check` runs the
gate and exits non-zero to hold:

| Source | Holds the release when | Clear it by |
| --- | --- | --- |
| Code scanning (CodeQL security and quality queries) | Any alert is open on the default branch | Fixing it, or a code owner dismissing it with a written reason |
| Dependabot alerts | An open alert has a patched version | Upgrading the dependency |
| `cargo audit` (RustSec) | A known vulnerability, or a yanked crate, is in `Cargo.lock` | Upgrading or replacing the dependency |
| Repository security advisories | An advisory is in triage or draft that this release does not fix | Fixing it in this release (see below) |
| Secret scanning | Any alert is open | Revoking the secret, then closing the alert |

Alerts with no patched version yet do not hold the release; the gate lists them as notes. A section the
script cannot read (for example secret scanning without security access) is reported as UNVERIFIED and
must be checked by hand on the Security tab; it never passes silently.

Never open a public issue for a repository advisory or a code scanning security alert: track those in the
private advisory, so an unfixed vulnerability is not disclosed early. A draft advisory fixed by the
pending release stays private through tagging. List its id in
`RELEASE_FIXES_ADVISORIES=GHSA-xxxx-xxxx-xxxx make release-check`; the gate reports it instead of
holding, and the code owner approving the release PR confirms the fix is in it.

## Steps

1. Make sure `main` is green and every PR meant for the release has merged. Run `make release-check`;
   if it holds, fix or dismiss the findings first.
2. Branch from `main`: `git switch -c release/vX.Y.Z origin/main`.
3. Batch the fragments and rebuild the changelog and version:

   ```bash
   go run github.com/miniscruff/changie@v1.24.0 batch auto --dry-run
   go run github.com/miniscruff/changie@v1.24.0 batch auto
   go run github.com/miniscruff/changie@v1.24.0 merge
   cargo check
   ```

4. Check the diff touches exactly the files above plus `.changes/`. Run `make verify` and
   `cargo publish --dry-run`.
5. Commit as `Version X.Y.Z` and open a PR with the changelog section and the `make release-check`
   output as its body; leave out any advisory ids until they are published. A code owner approves.
6. After it merges, tag the release PR's merge commit, not the tip of `main`:

   ```bash
   git switch main && git pull --ff-only
   sha=$(gh pr view <release-pr-number> --json mergeCommit --jq .mergeCommit.oid)
   git log -1 --oneline "$sha"   # must be the "Version X.Y.Z" commit
   git tag -a vX.Y.Z "$sha" -m "vX.Y.Z"
   git push origin vX.Y.Z
   ```

7. From a clean checkout of the tag, publish: `cargo publish`.
8. Create the GitHub release, then publish each advisory listed in `RELEASE_FIXES_ADVISORIES`, naming
   vX.Y.Z as the patched version:

   ```bash
   gh release create vX.Y.Z --title vX.Y.Z --notes-file .changes/vX.Y.Z.md
   ```

9. Check that crates.io and docs.rs show the version.

## Shipping new behavior safely

A library cannot turn a flag off in someone else's process, so the equivalents of
flags, staged channels and rollback are:

- **Feature flags.** Large or risky new behavior lands behind an off-by-default
  Cargo feature named `unstable-<name>`. Its rustdoc says it is outside the semver
  promise. Backblaze's own Rust consumers enable it first; it becomes a default (or
  the gate is removed) in a later minor release with an `Added` entry.
- **Staged channel.** A release with any `Changed`, `Removed` or `**Breaking:**`
  entry, or a change in a high-risk area, ships first as `X.Y.Z-rc.N`
  (`changie batch X.Y.Z-rc.1`, same steps as above). Cargo never selects a
  pre-release unless a caller asks for it, so `-rc` is the internal-first channel.
  Promote it to `X.Y.Z` after it has run in at least one internal consumer with
  no regressions.
- **One-step rollback.** `cargo yank --version X.Y.Z` stops new lockfiles from
  picking a broken release (existing lockfiles keep working); then ship the fix as
  a new patch. Reverting the commit on `main` (`git revert`) is the code rollback;
  the PR template's How to revert section says whether that is enough.

## Never

- Release while `make release-check` holds, or with an UNVERIFIED section nobody checked by hand.
- Move or delete a published tag, or reuse a version number. A crates.io version cannot be replaced; if
  a release is broken, `cargo yank` it and release a new patch version.
- Release from a branch other than `main`.
- Edit a released `.changes/vX.Y.Z.md` without a reason recorded in the PR.
