# b2-sdk 0.1.0 — release readiness and go-checklist

**Status:** Prepared, **paused for a code-owner audit of the SDK**. Do not release yet.
**Last updated:** 2026-12-10

## Purpose

This document captures the exact state of 0.1.0 release preparation and the
remaining steps, so the first release can be executed as a short checklist once
the SDK audit signs off. We are intentionally stopping **before anything that
publishes or is otherwise irreversible**. The permanent runbook is
[`RELEASE.md`](../RELEASE.md); this file is the point-in-time status and handoff.

## Decisions made

- **Crate name:** `b2-sdk` (available on crates.io; `backblaze-b2` and `b2` are
  already taken by others).
- **Data-plane posture:** **Preview** — the data plane ships behind the
  `unstable-data-plane` feature flag for 0.1.0, so its API can iterate without
  SemVer-breaking changes before it is stabilized.
- **MSRV:** Rust **1.88** (forced by the locked `icu`/`proptest`/`trybuild`
  graph), declared in `Cargo.toml` and enforced by a CI `msrv` job.
- **Version:** 0.1.0.

## Done (merged to `main`)

- **#112** — docs: reconcile SDK specs with live B2 verification.
- **#114** — fix(deps): bump `serde_json` to 1.0.157 (clears RUSTSEC-2026-0649 and
  RUSTSEC-2026-0650; `cargo audit` is clean).
- **#116** — chore: declare and enforce the Rust 1.88 MSRV, and require the `msrv`
  status check in the checked-in ruleset record.
- **Security gate:** the 6 open CodeQL code-scanning alerts were reviewed as false
  positives (protocol-mandated SSE-C key MD5, assert messages in unit tests, a
  tag-triggered workflow checking out a verified commit) and dismissed. 0 open.
  `make release-check` passes locally.

## Release preparation

- **#118** (merged 2026-12-08) — chore(release): prepare the 0.1.0 release state. Sets
  `version = 0.1.0` and `publish = true`, batches the changelog to
  `.changes/v0.1.0.md` (v-prefixed, as the release machinery requires), and
  repoints the breaking-change migration guard tests from the now-emptied
  `.changes/unreleased/` fragment paths to the durable `CHANGELOG.md`.
- **#216** (2026-12-10) — folds the 17 fragments merged after #118 (pre-release
  integrity and credential fixes, CI and release-gate changes, the usage guide)
  into the same `[0.1.0]` section, so the notes the tag publishes match `main`.
  `scripts/release_tag.py` only checks that `.changes/vX.Y.Z.md` exists, so a
  stale file would not have been caught at tag time.
  - **Open items to settle in review (good inputs for the audit):**
    - The changelog still names **RUSTSEC-2026-0649/0650** in plain text.
      Recommend genericizing to a dependency statement before the repo/crate goes
      public — for a *first* release this "fixed advisory" framing is inaccurate
      (no previously shipped version was vulnerable) and is needless exposure.
    - **Editorial:** whether maintainer-only entries (release tagging and
      publish rehearsal, signing-policy removal, the coverage floor, the full
      mutation-run release gate, regression test coverage) belong in the
      user-facing 0.1.0 notes. They are currently included; the trade-off is
      changelog/fragment traceability vs. a user-focused changelog.

## Open before tagging (as of 2026-12-10)

- **Security gate holds.** `make release-check` reports two open CodeQL alerts
  (`rust/cleartext-logging`, `tests/host_validation.rs` lines 22 and 50). Both flag
  an `assert!` message that prints a loop variable named `trusted`; every value
  bound to it is a public Backblaze hostname literal. CodeQL classifies the
  alerts as test code, and the same rule on the same kind of code was dismissed
  earlier as "used in tests". A code owner must dismiss them with a written
  reason, or the test is changed so the heuristic no longer matches.
- **Repository advisories are UNVERIFIED** by the script (the API returns 404 for
  that section); check the Security tab by hand.
- **Code-owner audit** of the SDK, as above.
- **#211 on 32-bit.** The `isize::MAX` chunk-size bound is confirmed by reading
  the code, not by a 32-bit build or run; a CI runner with the i686 target would
  close that.
- **Package contents.** The crate currently packages every tracked file (456
  files, 788 KiB compressed, including `.claude/`, `.github/`, `docs/` and
  `scripts/`) because `Cargo.toml` has no `include` or `exclude`. Decide whether
  to trim it before the first, irreversible publish.

## Security findings and advisories

The pre-release audits found four security-class issues — credentials echoed in
log/`Debug` output (`ClientOptions` URL credentials and bucket-error token
reflection) and untrusted-response denial of service (unbounded response
buffering and unbounded pagination). All four are fixed in the commits batched
into 0.1.0 and are disclosed as hardening in the `[0.1.0]` **Security** changelog
entries.

No GitHub/RUSTSEC security advisory is filed for them, by design:

- The crate was never published to crates.io — every pre-release commit carried
  `version = 0.0.0` and `publish = false` — so no released version is affected,
  and 0.1.0, the first published version, already contains the fixes.
- A GHSA/RUSTSEC advisory requires an affected *published* version range, which
  does not exist here. The changelog is the accurate public record.

The only third-party advisories in scope are **RUSTSEC-2026-0649/0650** in
`serde_json`, resolved by the 1.0.157 bump (#114); they are the dependency's, not
this crate's.

## STOP POINT — we pause here for the audit

Everything above is safe: **nothing has been released.** None of the steps in the
go-checklist below runs until the SDK audit is complete and the release is
explicitly approved.

## Go-checklist (run only after the audit approves)

### A. GitHub — self-serve with repository admin

1. Merge **#118**.
2. Create the **`crates-io` GitHub Environment** (optionally with required
   reviewers for a protected gate).
3. Set the repository variable **`CARGO_PUBLISH_ENABLED = true`**.
4. Re-apply the **live branch ruleset** to add `msrv` as a required status check.
   The checked-in `.github/rulesets/main.json` already lists it; the live ruleset
   must be updated to match, or the `msrv` job will not block merges.
5. Make the repository **public**. (One-way door — the publish job is gated on
   `repository.private == false`.)

### B. crates.io — NOT covered by GitHub admin (separate system; needs a crates.io account + token)

6. Sign in to crates.io (GitHub OAuth is login only) and generate an **API token**.
7. **One-time manual first publish — this *is* the 0.1.0 release and is
   irreversible** (crates.io versions can be yanked, never deleted). From a clean
   checkout of the tagged commit:
   ```
   cargo publish --locked
   ```
   crates.io cannot create a new crate via trusted publishing, so the first
   publish must be manual with a token. There is no name reservation.
8. Add the org as a crate owner, if a `backblaze-labs` crates.io team exists:
   ```
   cargo owner --add github:backblaze-labs:<team>
   ```
9. Configure **Trusted Publishing** on the crate's crates.io settings → repo
   `backblaze-labs/b2-sdk-rust`, workflow `release.yml`, environment `crates-io`.

### C. The button — every release AFTER 0.1.0

Once trusted publishing is configured, each later release is just an annotated tag
on the release-prep merge commit:
```
git tag -a vX.Y.Z -m "b2-sdk vX.Y.Z"
git push origin vX.Y.Z
```
→ `release.yml` runs verify-tag → dry-run → publish via OIDC. No token, no manual
step.

## Key facts / gotchas

- **GitHub admin ≠ crates.io admin.** crates.io is a separate system; repo/org
  admin grants nothing there.
- **The first publish of a new crate must be manual** (no name reservation, and
  trusted publishing cannot create a crate). So **0.1.0 itself is a manual
  publish**; the tag-push button applies from **0.1.1** onward.
- **crates.io does not require the GitHub repo to be public**, but (a)
  `release.yml`'s publish job does, and (b) publishing makes the crate source
  public on crates.io regardless of repo visibility.
- **Release notes must be v-prefixed:** `changie batch vX.Y.Z` →
  `.changes/vX.Y.Z.md`. `scripts/release_tag.py` and `release.yml` require the
  `v`; an unprefixed batch blocks the release and breaks the changelog links.
- **`publish = true` is set**, but the real release controls are
  `CARGO_PUBLISH_ENABLED` + a public repository + the protected `crates-io`
  environment — not the manifest flag.

## References

- [`RELEASE.md`](../RELEASE.md) — the permanent release runbook.
- Issues/PRs: #112, #114, #116, #118, #119.
