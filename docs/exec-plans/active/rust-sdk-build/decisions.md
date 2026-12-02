---
type: Plan
title: "Rust SDK build — resolved human-gated decisions"
description: "Authoritative resolutions for the needs-human issues that blocked Wave 1-3, so the autonomous build continues without stopping."
status: active
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/exec-plans/active/rust-sdk-build/plan.md
---

# Resolved decisions (unblocks Wave 1–3)

The first autonomous run reached `make verify` green with 11/34 capabilities at `PASS`; the rest are
`Skipped` because they hit **human-gated decisions** and the agent correctly filed issues instead of
guessing. This document resolves every such decision so the next run implements them end to end.

Each resolution below **is the contract**. Where it changes a spec, update that spec's
*Open questions* / *Areas of concern* section to `Resolved: see decisions.md §Dn` as you implement —
do not leave a contradiction in the spec. Resolutions were taken against the Go SDK (blazer, with
`file:line` citations) where blazer settles the question, and by recommendation + the Core SDKs page
where it does not. Follow the lean-code ladder (reuse / stdlib / minimum code; no new dependency for a
small need).

## D1 — Upload & part-upload host trust (#38 → unblocks #40, #41, #42, #43, #52, #53, #55)

**Decision.** A server-returned endpoint URL (`apiUrl`, `downloadUrl`, `uploadUrl`, part-upload URL) is
trusted only when **all** hold: scheme `https`; no userinfo; host equals or ends in a **Backblaze-owned
registrable domain** — `backblazeb2.com` **or** `backblaze.com`; and **redirects are never followed**.
Broaden `src/transport/host.rs` from the current `*.backblazeb2.com`-only allowlist to also accept
`*.backblaze.com` (and the `backblaze.com` apex), because B2 returns upload/part URLs on
`pod-NNNN-NNNN-NN.backblaze.com`. Apply this one validation to **upload and part-upload URLs** (not just
`apiUrl`/`downloadUrl`) through a single shared helper, **before the token is sent**.

**Rationale.** blazer does **no** host check on upload URLs — it copies the server URL verbatim
(`base/base.go:1331-1349`, `:1718-1735`) and POSTs the token to it (`:1467`, `:1773`); its only real
safeguard is refusing redirects (direct `RoundTrip`, `base/base.go:646-658`). A strict
`*.backblazeb2.com`-only policy would reject the documented pods on `backblaze.com` (#38). Accepting both
Backblaze registrable domains preserves the guarantee "never send the upload token off a Backblaze host,"
with the trust anchor that the URL+token came from an authenticated `b2_get_upload_url` /
`b2_get_upload_part_url` response over the already-validated api host.

**Required change.** `host.rs`: add the `.backblaze.com` suffix + `backblaze.com` apex to the accepted set;
keep `https` / port 443 (or default) / no-userinfo. Validate upload and part-upload URLs with it
(files-upload **R9**; the large-* specs). Ensure the `reqwest` backend is built with redirects disabled.

**Verify.** Tests accept `https://pod-000-1000-00.backblaze.com/...` and `https://f000.backblazeb2.com/...`;
reject `http://...`, a userinfo URL, `pod.backblaze.com.evil.com`, and a 3xx redirect response. Satisfies
#38's acceptance criteria (accepted real upload hosts + rejected lookalikes, tested before live token send).

## D2 — File names with dot segments (#45 → unblocks files-download-content, large-parallel-download name path, urls-native name path)

**Decision.** **Accept** file names containing `.` / `..` path segments and preserve them verbatim end to
end. Remove the local rejection. Encode the name by **per-segment percent-encoding** (unreserved chars
unescaped; `/` kept as the structural separator; space as `%20`, **never** `+`) and build the
download / native-download URL by **raw string concatenation**. **Never** pass the name through
`url::Url::parse` / `set_path` / `join` — the WHATWG `url` crate collapses `.` and `..`. The upload name
travels in the `X-Bz-File-Name` **header** (percent-encoded), so no URL normalization applies there.

**Rationale.** blazer keeps dot segments verbatim: it encodes via `base/strings.go:22-24`
(`QueryEscape`, `/` kept) and builds the download URL with `fmt.Sprintf` (`base/base.go:2126`); Go's HTTP
client does no RFC-3986 dot-segment removal, so `/file/bucket/a/../b` goes out unchanged. B2's namespace is
flat; the SDK's job is to transmit the exact name. (Blazer's base path encodes space as `+`, which is a
wart — we use `%20`.)

**Required change.** Delete the dot-segment rejection; add an `encode_name()` helper (raw per-segment
percent-encode, `%20` for space) used by **both** the `X-Bz-File-Name` header and the download/native URL
builders; guarantee no `url::Url` normalization touches the name path. Whether B2 collapses `..`
server-side is a **live-confirm** note, not a build blocker — the SDK's contract is to transmit the exact
name.

**Verify.** Round-trip test that `a/../b`, `./x`, `a//b`, a space, and a unicode name survive
encode → URL unchanged; a unit test that the built download URL for `a/../b` contains the literal
`a/../b`.

## D3 — urls-native-download bucket identity (#46)

**Decision.** The authorized-URL helper takes a **single matched bucket identity** — the `Bucket` returned
by `create`/`list`/`get` (or a `BucketRef { id, name }` it carries) — **not** two loose strings. **No**
service lookup (avoids an extra `b2_list_buckets` permission + round trip). The id/name pair is matched by
construction, so a mismatch is unrepresentable through the public API.

**Rationale.** Mirrors blazer's model (the caller holds the `Bucket` object); avoids a permission/network
dependency the current two-string signature would otherwise need to validate.

**Required change.** Change the public signature to accept the bucket descriptor; drop the two-loose-string
form. Keep a regression test asserting the URL uses the descriptor's name and that no mismatched pair can
be constructed publicly.

**Verify.** Test that the native URL uses the descriptor's name; the two-string constructor is gone from
the public API.

## D4 — lock-bypass-governance logging vs. no-new-deps (#54)

**Decision.** The SDK emits **no log output**. **Amend R7**: the governance bypass is an explicit,
required, typed opt-in (`BypassGovernance`) — that marker **is** the audit control; the SDK surfaces the
bypass in the request the caller constructed, and the **application owns audit logging**. Do **not** add a
logging dependency, and do **not** silently omit the event while claiming R7 is met — rewrite R7 to the
no-log contract.

**Rationale.** The crate has no `tracing`/`log` facade and a no-new-dependency rule; SDKs generally should
not emit their own logs. The lean-code ladder says don't add a dep for a small need. (If an in-SDK signal
is ever required later, the only acceptable form is an **optional, feature-gated** `tracing` span, off by
default — not needed now.)

**Required change.** Complete the per-call retention bypass using the existing marker (default-off),
preserving service errors; rewrite the lock/governance spec **R7** to "no SDK log output; the explicit
typed opt-in is the audit control."

**Verify.** Offline tests: bypass is off by default, requires the marker, and the retention setter honors
it; no logging dependency added to `Cargo.toml`. (Compliance/legal-hold refusal codes stay in #51, live.)

## D5 — Auth cache keyed clearing (#57)

**Decision.** Keep the **no-cross-process-lock** policy. Clear a persisted session only when the file's
stored `ApplicationKeyID` still matches the clearing client's key id (**best-effort keyed clear**); treat
not-exist as success. This is a best-effort guard, **not** a true compare-and-delete — the residual race is
**documented**. Worst case is one extra reauthorization (a cache miss), **never** use of a wrong-key
session.

**Rationale.** blazer keys the session on read and reuses it only on key-id match
(`b2/backend.go:303-310`), but clears with an unconditional `os.Remove` (`accountinfo.go:329-337`) under an
in-process mutex only (`accountinfo.go:108`) — racy across processes. The Rust SDK improves on that by
checking the key id before removal. A real fix (flock / lockfile) is **out of scope**; document the race
instead.

**Required change.** In the file session store's clear path, read the stored key id and remove only on
match (not-exist = ok); document the race in the module doc and the persistence spec.

**Verify.** Separate-process-style tests: clearing with a different key id leaves the other session intact;
clearing with the matching id removes it; a not-exist clear succeeds.

## D6 — Auth refresh on store failure (#58)

**Decision.** **Availability takes precedence.** Once the network authorize succeeds the in-memory session
is valid, so a persistence failure never **blocks** refresh: a stale-token **clear** or **save** failure
during refresh is **surfaced** to the caller (observable, never hidden) but the refreshed in-memory session
is still returned and used. Corrupt/oversized persisted data is a **cache miss → reauthorize** (blazer
parity). The stale on-disk token is not a security risk — the key secret is never persisted, and a stale
token simply fails and triggers another refresh.

**Rationale.** blazer hard-errors on load/save/clear I/O (`b2/backend.go:270-293`, `:327-330`), which blocks
refresh whenever the disk is unhappy. For an SDK, availability of a fresh token should win, with the
persistence error still observable so it is never silently hidden.

**Required change.** Amend the persistence spec so a clear/save failure **during refresh** yields a
non-fatal, surfaced error (the operation succeeds and the persistence failure is reported on a side channel
/ warning result), not a hard block; preserve credential safety and observable storage failures.

**Verify.** Offline tests: save-failure during refresh → token still returned **and** failure surfaced;
clear-failure → same; corrupt store → reauthorize; coalesced refresh stays single-flight.

## D7 — Single-pass multipart checksum contract (#60 → unblocks large-multipart, large-concurrent, large-unbound for non-replayable sources)

**Decision.** `large_file_sha1` in `fileInfo` is **optional and only ever a true value**. For a large upload:
(a) caller supplied a whole-file SHA-1 → send it in `fileInfo` on `b2_start_large_file`;
(b) source is replayable/seekable and no SHA-1 supplied → hash in one pass first (bounded memory, no buffering), then send it;
(c) source is single-pass (non-replayable), no SHA-1 supplied → **omit `large_file_sha1`**, upload normally, and report whole-file verification as **not performed** (never invent or fake one). Per-part SHA-1 verification still applies to every part.
No error, no buffering of the whole source, no automatic replay. Remove the `InvalidConfig` ("requires a replayable source or a supplied checksum") rejection.

**Rationale.** blazer sets `large_file_sha1` only when the caller supplies `Attrs.SHA1` (`b2/writer.go:602-604`) and otherwise omits it; it never buffers or hashes ahead for single-pass writers. B2 treats `large_file_sha1` as optional metadata. This satisfies both contracts: files-upload (no replay/buffer of single-pass sources) and the intent of large-multipart R8 (never an unverified value presented as verified).

**Required change.** Amend large-multipart **R8** to "SHA-1 is included when supplied or computable in one pass over a replayable source; omitted otherwise, and the result reports whole-file verification as unavailable." Reflect the same in files-upload R7-R8, the changelog, and the capability docs. Resolve #60 and mark the specs `Resolved: see decisions.md §D7`.

**Verify.** Offline tests: (1) 5,000,001-byte single-pass source, 5,000,000 part size, no checksum → completes, `start_large_file` request has no `large_file_sha1`, result flags verification unavailable; (2) caller-supplied SHA-1 → present in request; (3) replayable source → computed SHA-1 present and correct; (4) source read failure mid-parts → error surfaced, no finish call; (5) a fake/wrong SHA-1 is never sent. Add simulator demo subchecks for the same.

## Inherited / no new decision

- **#40, #41, #42, #43** (large-file uploads), **#52, #53** (SSE-B2 / SSE-C), **#55** (progress) are
  unblocked by **D1** (host) + **D2** (names). Implement them to their existing specs/plans; no separate
  decision is needed.
- **Live-confirm only** — **#49** (retention clear form), **#50** (SSE-C re-key), **#51** (lock refusal
  codes): build to the documented behavior and leave a one-line "confirm live before release" note. **Not**
  a build blocker (already the master plan's position).
- **Logistics** — **#37** (demo repository remote): the demo stays local unless a remote is configured;
  this is not a code decision and does not block the build.

## Bottom line

With **D1–D7**, every Wave 1–3 capability has a resolved contract and nothing should return a `needs-human`
`Skip` for a *decision* again. The only legitimate remaining `Skip`s are the simulator-unsupported set
(keys, hide, server-side-copy, notification-rules, the live lock paths, urls-native live auth), which the
master plan already proves by unit tests rather than a demo `PASS`.

## Reference audit: upload-host trust (#38)

Reference revision: [blazer cc405220](https://github.com/Backblaze/blazer/tree/cc4052204b1728ced3f93c9e512083383f984058).
Rust's resolved implementation validates adopted upload and part-upload URLs against
`backblaze.com` / `backblazeb2.com` (apex and subdomains), HTTPS, port 443, no userinfo
(`src/transport/host.rs:23-76`), before sending upload credentials
(`src/files/upload.rs:835-849`, `src/files/large_upload.rs:1257-1267`).
Redirects are disabled (`src/transport/reqwest_backend.rs:151`).

This is stricter than blazer's endpoint adoption: `base/base.go:1331-1349` and
`:1718-1735` copy the service-returned URL and token with no domain allowlist;
`:646-658` uses a direct RoundTrip rather than following redirects. Blazer's
credential-log controls are independent safeguards (`:328-372`, `:433-447`),
not a reason to weaken Rust's host validation. Redaction prevents diagnostic
exposure; it cannot prevent a credential being transmitted to a wrongly trusted host.

**SECURITY SIGN-OFF REQUIRED (#38): confirm that every accepted subdomain of
`backblaze.com` and `backblazeb2.com` is controlled to the required trust level.**
No domain, scheme, port, userinfo or redirect policy is changed by this audit.

## Reference audit: governance-bypass logging (#54)

D4 matches established SDK behavior. At blazer revision `cc4052204b1728ced3f93c9e512083383f984058`,
`base/base.go:1486-1498` accepts a per-call optional bool for DeleteFileVersion;
`:1502-1511` accepts a per-call bool for UpdateFileRetention. Neither operation
emits a dedicated SDK audit event. Generic request diagnostics are not a durable
audit log. Rust's `BypassGovernance` opt-in (`src/files/delete.rs:12-23`,
`src/files/retention.rs:42-49`) is likewise per call and default-off. The SDK emits
no bypass audit log; applications own durable audit logging. There is no Rust
behavior divergence requiring a code change for #54. This settles SDK parity,
without representing acceptance of an application's separate audit obligations.

## Reference audit: staged preview API contracts (#45 / #46)

PR #47's intermediate name-download API rejects dot-segment names and accepts a
loose bucket ID/name pair for authorized URLs. PR #65 supersedes both: raw name
path segments are preserved, and the authorized URL accepts an opaque BucketRef
(`src/files/download.rs:510-529`, `src/urls.rs:163-198`, `src/types/bucket.rs:74-116`).
Blazer `cc4052204b1728ced3f93c9e512083383f984058` passes the escaped name through and binds the
URL to its Bucket's name (`base/base.go:2118-2127`, `base/strings.go:22-24`).
BucketRef is Rust's way to bind the token's bucket ID to that name; blazer's Go
object API is the precedent, not an identical public signature.

The crate remains `publish = false` and version `0.0.0`. Under the explicit
release constraint that nothing is published until the entire stack lands,
these temporary contracts never reach a published release. They do not block a
staged bottom-up merge; a human reviewer must acknowledge the intermediate state
and its later API change. Git users of intermediate commits can still observe it.
No backport into #47 is proposed. D2 and D3 remain the final contracts, and live
B2 confirmation of name handling remains a separate release verification task.

**Acceptance for staged review.** The superseding behavior is in #65 commit
`71c50c8015b7df03feaffdbd6c6d7faf0fa452e6` (`src/files/download.rs:431-439`,
`src/urls.rs:57-67`) and commit
`272d08a55af5e4c29968597d7fd177bc9d7faf35` (`src/types/bucket.rs:63-89`,
`src/urls.rs:128-156`). #47's temporary contracts are intentional and pre-release
only: the crate is version `0.0.0` with `publish = false`, and nothing built on
#47 alone publishes. A reviewer approving #47 explicitly accepts those
intermediate contracts, not the final API; #65 supplies the superseding behavior.
