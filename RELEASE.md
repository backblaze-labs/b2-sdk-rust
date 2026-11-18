# Releasing the B2 SDK for Rust

A release is a reviewed version commit on `main`, an SSH-signed `vX.Y.Z` tag on that commit,
and the same version published to crates.io. The changelog follows
[blazer's Changie flow](https://github.com/Backblaze/blazer/blob/main/RELEASE.md): fragments in
`.changes/unreleased/` are batched and merged by [Changie](https://changie.dev).

The repository is currently private, the crate name is provisional, and `Cargo.toml` contains
`version = "0.0.0"` and `publish = false`. This setup does not authorize a release. The
[`Release` workflow](.github/workflows/release.yml) defaults to a publish dry-run; its separate
upload job requires explicit human enablement and public repository visibility.

Publishing is a maintainer action. Agent sessions cannot run `cargo publish` (only `--dry-run`); a
`PreToolUse` hook in `.claude/hooks/publish-gate.sh` denies it.

## Human prerequisites

Two crate-level decisions must be completed by a human in a reviewed PR:

1. **Choose and reserve the crates.io crate name under Backblaze ownership.** Update
   `package.name` in `Cargo.toml` and regenerate `Cargo.lock` if the placeholder name changes.
2. **Authorize package publication.** Change `publish = false` to `publish = true` (or the
   explicit registry allowlist `publish = ["crates-io"]`). Do not bypass this setting in CI.

Before the first release, a human must also select a real version through Changie and make
the repository public. Version `0.0.0` is rejected by the tag gate. Cargo itself rejects
`cargo publish --dry-run` while `publish = false`; use `cargo package --locked` for a local
packaging check during development. A signed tag still cannot cause an upload while the
repository is private or the publishing opt-in below is absent.

To enable automated publication, a repository administrator must:

- Create a `crates-io` GitHub environment with required maintainer approval and restrict it
  to release tags. Configure a crates.io trusted publisher for owner `backblaze-labs`,
  repository `b2-sdk-rust`, workflow `release.yml`, and environment `crates-io`. The official,
  SHA-pinned `rust-lang/crates-io-auth-action` obtains a short-lived publishing token and
  revokes it after the job; no long-lived crates.io secret is stored in GitHub. If crates.io
  requires an initial manual publication before publisher registration, a human performs
  that first release using the manual route below while automated uploads remain disabled.
- Set repository variable `CARGO_PUBLISH_ENABLED` to `true` only after the
  prerequisites and environment protection are ready. An unset value keeps uploads disabled;
  removing the variable disables future uploads again.

The tag workflow verifies the signature and metadata, then checks out the verified immutable
commit for `cargo test --locked`, `cargo clippy --locked --all-targets -- -D warnings`, and
`cargo publish --dry-run --locked --registry crates-io`. The dry-run job receives no publishing
credential or OIDC permission. Only after it succeeds can the opt-in upload job enter the
protected environment, exchange its OIDC identity for a token, and run `cargo publish`.
This change does not configure the opt-in, trusted publisher, environment, or repository visibility.
GitHub checkout authentication is separate from crates.io/OIDC publishing authentication.
All three jobs can use GitHub's read-only repository token for checkout; only `publish` can
request an OIDC identity and obtain a crates.io publishing token.

## Maintainer signing keys

Release tags use Git's SSH signing format (Git 2.34+ and OpenSSH). The public keys trusted by
`git verify-tag` are checked in at [`.github/release/allowed_signers`](.github/release/allowed_signers).
The initial key is `goanpeca`'s GitHub-registered `signkey-backblaze`, key ID `921659`, fingerprint
`SHA256:HcjVHuvR9pE+31GiX3U1zSt7Xv+ymkRI4xAjw/dx5s0`.

Before merging a key enrollment or rotation, a code owner must confirm the public key and
fingerprint directly with the maintainer. Add the public key in OpenSSH allowed-signers format
with `namespaces="git"`; private keys stay with their owners. Remove revoked keys in a reviewed
PR. CI checks out `main` for both the verifier and trust list, so keys introduced only in a tag
cannot authorize that tag. It rejects unsigned/lightweight tags, unknown signing keys, a release
target changed since the push, a renamed signed tag, commits outside `main`, version
mismatches, and missing `.changes/vX.Y.Z.md` release notes.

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

1. Make sure `main` is green and every PR meant for the release has merged. Run the local health
   checks `make verify` and `make release-check` (the latter needs authenticated `gh`, `jq`,
   and `cargo-audit`). If the security gate holds, fix or dismiss the findings first; check any
   UNVERIFIED section by hand. Complete the human prerequisites above before publishing.
2. Branch from `main`: `git switch -c release/vX.Y.Z origin/main`.
3. Add user-facing fragments with `make changelog-new`. Batch them and rebuild the changelog
   and `Cargo.toml` version. For the first release, explicitly choose a version such as
   `v0.1.0`, rather than letting an automatic bump choose it. Replace `vX.Y.Z` below with the
   approved version. For later releases, `auto` follows the fragment kinds:

   ```bash
   go run github.com/miniscruff/changie@v1.24.0 batch vX.Y.Z --dry-run
   go run github.com/miniscruff/changie@v1.24.0 batch vX.Y.Z
   go run github.com/miniscruff/changie@v1.24.0 merge
   cargo check
   ```

4. Check that the version, `Cargo.lock`, generated changelog and `.changes/vX.Y.Z.md` agree.
   Commit as `chore: prepare vX.Y.Z`, then run `make verify` and
   `cargo publish --dry-run --locked --registry crates-io` from the clean checkout. Keep
   `publish = false` until the human prerequisite is completed; its refusal is a release block.
5. Open a PR with Context, Changes and Verification, including the changelog section and the
   `make release-check` output; leave out any advisory ids until they are published. A human
   code owner approves and merges it.
6. After it merges, tag the release PR's merge commit, not the tip of `main`:

   ```bash
   git switch main && git pull --ff-only
   sha=$(gh pr view <release-pr-number> --json mergeCommit --jq .mergeCommit.oid)
   git log -1 --oneline "$sha"   # must be the reviewed release commit
   git fetch origin main --tags
   git -c gpg.format=ssh -c user.signingkey=/path/to/maintainer-key \
     tag -s vX.Y.Z "$sha" -m "vX.Y.Z"
   make release-tag-check TAG=vX.Y.Z
   git push origin refs/tags/vX.Y.Z
   ```

   Use the private key path for signing. The `.pub` public key belongs only in
   `allowed_signers`, never in the documented signing command.
   `make release-tag-check` must run from the trusted `main` checkout with current `origin/main`.
   The CI gate runs `git verify-tag` with that checkout's allowed-signers file and checks the
   push event's peeled commit against the tag target. When the event identifies the annotated
   tag object, that identity must also match. Signature and metadata checks use the captured
   tag object before handing its immutable commit to subsequent jobs.
7. Inspect the `Release` workflow. With the opt-in unset, it performs only the dry-run. With all
   prerequisites complete and the opt-in set, approve the protected `crates-io` environment to
   publish. For a manual human release, leave automated uploads disabled and, from a clean
   checkout of the verified tag, run `cargo publish --locked --registry crates-io` with the
   maintainer's crates.io credentials. Use one publication route per version.
8. After crates.io publication succeeds, create the GitHub release, then publish each advisory
   listed in `RELEASE_FIXES_ADVISORIES`, naming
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
