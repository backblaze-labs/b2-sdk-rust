---
type: Spec
title: "Transport and authorization (foundation)"
description: "Numbered requirements and design for the Client, authorization session, refresh, transport seam and host validation."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/foundation/transport-auth/intent.md
---

# Spec: Transport and authorization (foundation)
From: intent.md (Felipe Fumero). Status: ready for review.
Foundation module: every capability depends on it. It provides the `b2_authorize_account` session and the
transport seam; the user-facing persistence capability (`client.auth_persistence`) is
`features/client-auth-persistence`.

## What it does
Constructs the `Client`, authorizes on construction, caches and shares the `AuthSession` across clones,
refreshes it once per operation on an expired-token 401 (coalescing concurrent refreshes), validates every
B2 endpoint before use, sets the User-Agent, and exposes the `HttpTransport` seam for a custom backend or
the in-crate test transport.

## What it does not do
No feature operations (buckets, files, keys live in their own folders); no retry backoff policy (that is
`foundation/errors-retries`); no blocking client (a later feature); no env-var reading (the caller passes
credentials in); no S3 / SigV4.

## Limits & caveats
Async-only (tokio). Endpoints must be HTTPS on `backblazeb2.com` or `backblaze.com`, including their
subdomains; the allowlist is overridable only via a
`danger_`-prefixed builder for the local simulator. No whole-call timeout by default — the caller bounds an
operation with a deadline. A second consecutive 401 is an error, not a second re-login.

Sources: Core SDKs page §7 (login/token refresh) and §9 (defaults, worked example); the Blazer usage
guide (Client, persistence, custom transport); the agent-readiness R-table (R02–R09). Where the external
research and the Core SDKs page disagree, the Core SDKs page wins.

## Requirements

- **R1.** `Client::new(key_id, key, options)` MUST authorize via `GET /b2api/v4/b2_authorize_account`
  with HTTP Basic auth (`key_id:key`). Wire shape (verified against blazer `internal/b2types/b2types.go`
  `AuthorizeAccountResponse`, `APIInfo`, `StorageAPIInfo`, `Allowed`): top-level `accountId`,
  `authorizationToken`, `applicationKeyExpirationTimestamp`, and `apiInfo.storageApi` with `apiUrl`,
  `downloadUrl`, `s3ApiUrl`, `recommendedPartSize`, `absoluteMinimumPartSize`, `capabilities`, and
  `allowed` (`buckets[]` of `{id, name}`, `capabilities`, `namePrefix`). For a master key `allowed.buckets`
  and `allowed.namePrefix` are JSON `null`, not absent; a deleted bucket has `name: null`. Unknown blocks
  (for example `apiInfo.groupsApi`) are ignored. — Verify: unit test against a verbatim
  v4 fixture covering master, single-bucket, multi-bucket and deleted-bucket (`name: null`) keys.
- **R2.** `Client` MUST be concrete (no type parameters), `Clone + Send + Sync + Debug + 'static`, and
  cheap to clone (`Arc<ClientInner>`); every public async method's future MUST be `Send`. — Verify: a
  compile-time `assert_send` test calling each public method inside `tokio::spawn`.
- **R3.** The authorized `AuthSession` (token, `apiUrl`, `downloadUrl`, part sizes, `allowed`) MUST be
  cached and shared across cloned `Client` handles. — Verify: clone a client, assert both handles issue
  requests without a second authorize call (mock transport counts authorizes).
- **R4.** On HTTP 401 from any non-upload endpoint, the SDK MUST re-authorize at most once per operation
  and coalesce concurrent refreshes into a single `b2_authorize_account` call, unless the B2 code is
  `unauthorized` or `access_denied` (permission/lock failures; no re-auth). A 401 with
  `expired_auth_token`, `bad_auth_token`, or a missing/unparseable code re-authorizes. It MUST NOT re-login
  if `b2_authorize_account` itself returned 401. (Blazer re-authorizes on any such 401 regardless of code,
  `base/base.go` `Action` case 401, and coalesces by generation, `b2/backend.go` `withReauth` /
  `reauthorizeIfUnchanged`; the `unauthorized` carve-out is the Core SDKs table and `access_denied` is the
  governance-lock refusal verified live for `files-delete-version` — both deliberate narrowings so a
  permission failure is not masked by a wasted re-login.) — Verify: a barrier-synchronized test where 16
  in-flight calls receive 401 simultaneously asserts exactly 1 refresh and 16 retried successes; a second
  consecutive 401 returns `Err`; a 401 `access_denied` triggers no re-authorize and surfaces the error.
- **R5.** Credentials MUST use a redacting wrapper type: never appear in `Debug`, `Display`, error
  strings or tracing; the `Authorization` header MUST be marked sensitive. — Verify: a canary test seeds
  a secret marker, triggers every error variant and `{:?}`/`{}` formatting, and asserts the marker's
  substring count in the output is 0.
- **R6.** All endpoints adopted from B2 responses (`apiUrl`, `downloadUrl`, `uploadUrl` and
  part-upload URL) MUST be validated before sending a token as `https` on port 443, with
  no userinfo and a host equal to or a subdomain of `backblazeb2.com` or `backblaze.com`; HTTP redirects
  MUST be disabled. Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D1. A `danger_`-prefixed builder
  method overrides the allowlist for the local simulator only and also permits `http` and non-443 ports.
  Blazer is silent on a host allowlist and redirects; it checks only the scheme (`b2/b2.go`
  `validateServiceURL`: https required, http only for loopback or via `InsecureAPIBase`) and applies the
  same rule to URLs restored from a saved session. This requirement is therefore stricter than blazer by
  design (recommendation, blazer silent, unverified live); a saved session whose URLs fail validation MUST be discarded and
  re-authorized, as in blazer. — Verify: host tests accept both trusted domain apexes and pod hosts,
  reject HTTP, userinfo, malformed ports and lookalikes with `InvalidUrlHost`, and a wire test verifies
  that a 302 response is returned without following it or forwarding the token.
- **R7.** The SDK MUST send `User-Agent: b2-sdk/<version> (rust/<rustc>; <os>/<arch>)`, allow a caller
  suffix appended after it, and reject a suffix containing CR/LF or invalid HTTP header characters.
  (Blazer sends `blazer/<version>` with caller agents prepended, `base/base.go` `getUserAgent`; the
  `b2-sdk/<version>` token and append order follow Core SDKs §9, recommendation where blazer differs.
  Blazer does not validate CR/LF; Rust's `HeaderValue` already refuses it.) — Verify: a unit test
  asserts the formatted header and that `"app/1.0\r\nX-Evil: 1"` fails with `InvalidConfig`.
- **R8.** Construction MUST accept, through options: a custom transport (the `HttpTransport` trait
  implementation), an API base override, and a session store. The default session store is in-memory; a
  file-backed store persists the token and endpoints (never the application key) and reauthorizes on
  missing/corrupt/oversized cached data. Oversized means more than 1 MiB (1,048,576 bytes), a corrupt or
  oversized file is a cache miss and not an error, a cached session is reused only for the same
  `ApplicationKeyId` and with all required fields present, and the file's parent directory is created
  private (0700 on Unix). Verified against blazer `b2/accountinfo.go` (`maxAccountInfoFileBytes = 1 << 20`,
  `ErrInvalidAccountInfo`, `NewAccountInfoFile`) and `base/base.go` `AuthData` (stored fields:
  `ApplicationKeyID`, `AccountID`, `AuthToken`, `APIURL`, `DownloadURL`, `S3URL`, `AbsMinPartSize`,
  `RecommendedPartSize`, `AllowedBuckets`, `AllowedPrefix`, `AllowedCapabilities`). — Verify: a round-trip test writes a session with the file
  store, constructs a new client from it, and asserts no authorize call occurs; a corrupt-file test
  asserts a clean reauthorize. The `SessionStore` trait returns typed errors and supports clearing;
  custom implementations must migrate from the original best-effort interface. I/O and unsafe mode
  errors during construction surface as `ErrorKind::SessionStore`, while invalid cache data is a client cache miss.
  During refresh, clear/save failures are non-fatal and available through `Client::take_persistence_warnings`;
  see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D6.
- **R9.** No whole-call timeout is set by default; the caller bounds an operation with a context/deadline.
  Connect and idle-pool timeouts have documented defaults (connect 10s, pool-idle 60s) — recommendation
  (timeout defaults remain unverified live; blazer uses Go's `http.DefaultTransport`, `base/base.go` `getTransport`, and no whole-call
  timeout). — Verify: a test
  asserts a long transfer is not aborted by a client-level total timeout, and that a caller deadline does
  cancel it.

## Design

`Client` wraps `Arc<ClientInner>` holding the `HttpTransport`, the `AuthSession` behind an
`Arc<RwLock<…>>` plus a refresh gate (a `tokio::sync::Mutex` and a monotonic generation counter so
concurrent 401s coalesce onto one authorize), the configured options, and the session store. `Client::new`
authorizes immediately and populates the session. Domain sub-clients (`buckets()`, `keys()`, `files()`)
are cheap views over the same `ClientInner`.

Authorization lives in `src/auth/`; the session type and the refresh gate are here. The transport seam
(`HttpTransport`, the reqwest backend with User-Agent/timeouts/no-redirects/host-allowlist, and the mock)
is in `src/transport/`. Host validation is a shared helper used by both authorize and upload-URL adoption.

The session store is a trait with an in-memory default and a file-backed implementation (atomic replace,
private permissions), storing a JSON document of token + endpoints + part sizes, never the key.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Credentials never logged | R5 (redacting wrapper, sensitive header) |
| Offline unit-testable | R1, R3, R4, R8 via the `HttpTransport` mock |
| `Client` concrete, cheap clone, `Send`/`Sync` | R2 |
| HTTPS allowlisted host, no redirects | R6 |
| §9 timeout defaults | R9 |

## Open questions from the intent

- File-store format/location: resolved — JSON document, caller supplies the path, 1 MiB cap, private parent
  directory, never the key; verified against blazer `b2/accountinfo.go` (`NewAccountInfoFile`,
  `maxAccountInfoFileBytes`). (R8)
- Endpoint trust domains: Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D1.
- Host-allowlist override: resolved — a `danger_`-prefixed builder method, not a cargo feature. Blazer's
  analogue is the `InsecureAPIBase` option (`b2/b2.go`), also a builder-level opt-in, which supports the
  choice; the allowlist itself is a recommendation (blazer silent, unverified live). (R6)
- 401 handling for permission failures: resolved — no re-auth for code `unauthorized` or `access_denied`
  (the governance-lock refusal), re-auth for every other non-upload 401; blazer re-auths on all, the Core
  SDKs table and the live `access_denied` finding narrow it. (R4)
- Connect / pool-idle defaults: resolved — 10s / 60s, recommendation (blazer silent, unverified live). (R9)
- Clock/token lifetime: resolved — no proactive expiry refresh; the session is refreshed only on a 401
  (blazer has no proactive refresh either; `base/base.go` `Action`). (R4)

## Areas of concern

1. The coalesced-refresh gate is concurrency-critical; a wrong generation check causes either a refresh
   storm or a missed refresh. Owner: Applied AI. Covered by R4's barrier test and a surviving-mutant gate.
2. Host validation is a security boundary (token exfiltration); it must reject look-alike hosts and
   userinfo URLs. Owner: Applied AI / security reviewer. Covered by R6.
