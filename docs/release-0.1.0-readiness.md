# b2-sdk 0.1.0 — release readiness and go-checklist

**Status:** Code-owner audit remediation **merged**; a required-status-check merge
gate is now **live** on `main`. Still blocked on: (1) code-owner **sign-off**, and
(2) the 0.1.0 **release notes must be re-batched** (~89 un-batched fragments). Do not
publish yet.
**Last updated:** 2026-12-11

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
- **Code-owner audit remediation (#250–#272):** the pre-0.1.0 audit's code, test,
  and docs findings are fixed and merged — bounded transport/authorization timeouts
  (#260), bounded multipart retry memory (#261), simulator credential/required-field
  hardening (#266), real-B2 live tests for keys/retention/notifications (#265, #267),
  configurable retry/timeouts, and the session-cache application-key check.
- **Merge gate is now enforced live on `main` (#271, #272).** The repository ruleset
  requires: `verify` (ubuntu/macos/windows), `msrv`, `mutation-diff`, `coverage`,
  `changelog`, `release-tests`, `cargo-audit`, `zizmor`, `feature clippy`,
  `standalone-simulator`, and both CodeQL analyze jobs. The checked-in
  `.github/rulesets/main.json` matches the enforced list. (The audit's remaining
  gate items — org-admin bypass removal, merge queue, `review-risk` hardening — are
  tracked on #233 and are not release blockers.)

## Release preparation

- **#118** merged the `0.1.0` manifest and release preparation. The crate is
  `b2-sdk` with `publish = true`; no release has been published.
- **Release notes are NOT yet complete — a re-batch is required before tagging.**
  `.changes/unreleased/` currently holds ~89 un-batched fragments from the
  audit-closeout wave (connection/API timeouts, the retry policy, new large-file
  cancel/list operations, and the issue-239 public-API renames) that are **not** in
  `.changes/v0.1.0.md`. Re-batch them (`changie batch v0.1.0` + `changie merge`, per
  [`RELEASE.md`](../RELEASE.md)) before tagging. Tracked by #216 (the stale #217 batch
  PR was closed).
  - **Wording review needed:** the issue-239 fragments read "**0.2.0 renames `X` to
    `with_X`**". Since 0.1.0 is the first published version, there is nothing to rename
    *from* publicly, so that framing is wrong for the 0.1.0 notes and must be corrected
    (or those fragments re-targeted) during the re-batch.
- Complete the audit sign-off, the notes re-batch, and the remaining human release
  prerequisites before tagging.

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

1. Confirm the audit sign-off and release preparation are approved. **(Pending.)**
2. **Re-batch the 0.1.0 release notes** so `.changes/v0.1.0.md` and `CHANGELOG.md`
   include every unreleased fragment, then correct the issue-239 rename wording (see
   "Release preparation" above). **(Pending — #216.)**
3. ~~Create the **`crates-io` GitHub Environment**.~~ **Done** — the `crates-io`
   environment exists.
4. Set the repository variable **`CARGO_PUBLISH_ENABLED = true`** (gates the automated
   `release.yml` publish job; not needed for the one-time manual first publish in B7).
5. ~~Re-apply the live branch ruleset to add `msrv`.~~ **Done** — the live ruleset
   enforces `msrv` (and the rest of the gate); `.github/rulesets/main.json` matches it.
6. ~~Make the repository **public**.~~ **Done** — the repository is already public.

### B. crates.io — NOT covered by GitHub admin (separate system; needs a crates.io account + token)

7. Sign in to crates.io (GitHub OAuth is login only) and generate an **API token**.
8. **One-time manual first publish — this *is* the 0.1.0 release and is
   irreversible** (crates.io versions can be yanked, never deleted). From a clean
   checkout of the tagged commit:
   ```
   cargo publish --locked
   ```
   crates.io cannot create a new crate via trusted publishing, so the first
   publish must be manual with a token. There is no name reservation.
9. Add the org as a crate owner, if a `backblaze-labs` crates.io team exists:
   ```
   cargo owner --add github:backblaze-labs:<team>
   ```
10. Configure **Trusted Publishing** on the crate's crates.io settings → repo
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
