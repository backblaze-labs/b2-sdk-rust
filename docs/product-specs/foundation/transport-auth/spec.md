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
Async-only (tokio). Endpoints must be HTTPS on `*.backblazeb2.com`; the allowlist is overridable only via a
`danger_`-prefixed builder for the local simulator. No whole-call timeout by default — the caller bounds an
operation with a deadline. A second consecutive 401 is an error, not a second re-login.

Sources: Core SDKs page §7 (login/token refresh) and §9 (defaults, worked example); the Blazer usage
guide (Client, persistence, custom transport); the agent-readiness R-table (R02–R09). Where the external
research and the Core SDKs page disagree, the Core SDKs page wins.

## Requirements

- **R1.** `Client::new(key_id, key, options)` MUST authorize via `GET /b2api/v4/b2_authorize_account`
  with HTTP Basic auth (`key_id:key`) and parse the nested `apiInfo.storageApi` (`apiUrl`, `downloadUrl`,
  `recommendedPartSize`, `absoluteMinimumPartSize`) and `allowed`. — Verify: unit test against a verbatim
  v4 fixture covering master, single-bucket, multi-bucket and deleted-bucket (`name: null`) keys.
- **R2.** `Client` MUST be concrete (no type parameters), `Clone + Send + Sync + Debug + 'static`, and
  cheap to clone (`Arc<ClientInner>`); every public async method's future MUST be `Send`. — Verify: a
  compile-time `assert_send` test calling each public method inside `tokio::spawn`.
- **R3.** The authorized `AuthSession` (token, `apiUrl`, `downloadUrl`, part sizes, `allowed`) MUST be
  cached and shared across cloned `Client` handles. — Verify: clone a client, assert both handles issue
  requests without a second authorize call (mock transport counts authorizes).
- **R4.** On HTTP 401 with B2 code `expired_auth_token` (or `bad_auth_token` when a cached session
  existed) from any non-upload endpoint, the SDK MUST re-authorize at most once per operation and
  coalesce concurrent refreshes into a single `b2_authorize_account` call. It MUST NOT re-login if
  `b2_authorize_account` itself returned 401. — Verify: a barrier-synchronized test where 16 in-flight
  calls receive 401 simultaneously asserts exactly 1 refresh and 16 retried successes; a second
  consecutive 401 returns `Err`.
- **R5.** Credentials MUST use a redacting wrapper type: never appear in `Debug`, `Display`, error
  strings or tracing; the `Authorization` header MUST be marked sensitive. — Verify: a canary test seeds
  a secret marker, triggers every error variant and `{:?}`/`{}` formatting, and asserts the marker's
  substring count in the output is 0.
- **R6.** All endpoints adopted from an authorize response (`apiUrl`, `downloadUrl`, and later
  `uploadUrl`) MUST be validated as `https` on port 443 with a host ending in `.backblazeb2.com` (or
  equal to `api.backblazeb2.com`), and HTTP redirects MUST be disabled. A `danger_`-prefixed builder
  method overrides the allowlist for the local simulator only. — Verify: a test injects `http://…`,
  a userinfo URL, `https://backblazeb2.com.attacker.tld` and a 302 redirect and asserts a non-followed
  `InvalidUrlHost` error with zero token leak.
- **R7.** The SDK MUST send `User-Agent: b2-sdk/<version> (rust/<rustc>; <os>/<arch>)`, allow a caller
  suffix, and reject a suffix containing CR/LF or invalid HTTP header characters. — Verify: a unit test
  asserts the formatted header and that `"app/1.0\r\nX-Evil: 1"` fails with `InvalidConfig`.
- **R8.** Construction MUST accept, through options: a custom transport (the `HttpTransport` trait
  implementation), an API base override, and a session store. The default session store is in-memory; a
  file-backed store persists the token and endpoints (never the application key) and reauthorizes on
  missing/corrupt/oversized cached data. — Verify: a round-trip test writes a session with the file
  store, constructs a new client from it, and asserts no authorize call occurs; a corrupt-file test
  asserts a clean reauthorize.
- **R9.** No whole-call timeout is set by default; the caller bounds an operation with a context/deadline.
  Connect and idle-pool timeouts have documented defaults (connect 10s, pool-idle 60s). — Verify: a test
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

- File-store format/location: resolved — JSON document, caller supplies the path (as Blazer's
  `AccountInfoFile`). (R8)
- Host-allowlist override: resolved — a `danger_`-prefixed builder method, not a cargo feature. (R6)

## Areas of concern

1. The coalesced-refresh gate is concurrency-critical; a wrong generation check causes either a refresh
   storm or a missed refresh. Owner: Applied AI. Covered by R4's barrier test and a surviving-mutant gate.
2. Host validation is a security boundary (token exfiltration); it must reject look-alike hosts and
   userinfo URLs. Owner: Applied AI / security reviewer. Covered by R6.
