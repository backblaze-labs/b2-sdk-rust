---
type: Plan
title: "Native download URLs and download authorizations"
description: "Files, order of work and green condition for native URL construction and b2_get_download_authorization."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/urls-native-download/spec.md
---

# Plan: Native download URLs and download authorizations (from intent.md and spec.md)

Wave: 1. Depends on: foundation (Wave 0).

## Files that change

- `src/urls.rs` (new; module not listed in ARCHITECTURE.md, add the row there): `UrlClient`, `DownloadToken`, pure `validate_ttl`, URL builders. Reached through `client.urls()` in `src/client.rs`.
- `src/types/`: reuse the shared path-segment percent-encoder; add request/response types for `b2_get_download_authorization`.
- `src/lib.rs`: re-export `UrlClient` and `DownloadToken`.
- `tests/urls_native_download.rs` (new): offline tests against `MockTransport`, including the doc-grep check for R7.
- `tests/fixtures/v4/`: `b2_get_download_authorization` request/response, 401 `expired_auth_token`, 401 `unauthorized`/403 missing `shareFiles`.
- `.changes/unreleased/`: changie fragment.
- `../rust-sdk-demo/src/capabilities/urls_native_download.rs`: fill the stub for capability `urls.native_download`.

## Order of work

1. Write failing URL tests first: `a b+c/é.txt` must give `a%20b%2Bc/%C3%A9.txt` (R1).
2. `download_url` over the session's validated download base (R1); `download_url_by_id` with query-escaped file ID, empty ID rejected (R2).
3. `validate_ttl(Duration) -> Result<u64>` as a pure function with the truncating `as_secs` table: 0, 0.5s, 1s, 1.9s, 604800s, 604801s, 1000 days minus 1s, 1000 days (R4).
4. `auth_token`: POST `{apiUrl}/b2api/v4/b2_get_download_authorization` through the standard authenticated JSON path; assert body and response mapping (R3).
5. `DownloadToken` newtype: redacted `Debug`/`Display`, `expose()` only; apply to `auth_url` output (R6).
6. Apply D3: capture a matched, immutable `BucketRef` from trusted bucket responses or named allowed session entries, and test create/list/get/update response paths, deserialization, mutation, and absence; delete responses are excluded because the bucket no longer exists; `auth_url` never looks up a bucket. `auth_url`: whole object name as prefix, form-encoded sorted query (`Authorization`, `b2ContentDisposition`, space as `+`), CR/LF disposition rejected before any request (R5).
7. Single coalesced 401 refresh; 401 `unauthorized`, 403 and 400 surface as `ErrorKind::Api` without retry (R8).
8. Prove no built URL contains the session token (R9).
9. Rustdoc stating prefix scope and bearer-credential nature, plus the CI doc-grep check (R7).
10. Add the changie fragment; fill the demo stub; run the green condition below.

- **Simulator endpoint work:** Implement `b2_get_download_authorization` with synthetic, non-secret tokens scoped to the requested bucket, prefix, duration and optional disposition; reject invalid bucket/duration without issuing a token. Validate those tokens on simulated name downloads, including prefix/bucket mismatch and expiry, without treating the account token as a download token. Preserve the existing simulator's documented account-key capability limitation and make clock behavior controllable in tests.
- Add failing offline tests for valid scoped access, incorrect prefix/bucket, expiration and malformed requests, then run the existing simulator demo checks with a seeded bucket. Sources: [download authorization](https://www.backblaze.com/apidocs/b2-get-download-authorization), [download by name](https://www.backblaze.com/apidocs/b2-download-file-by-name), and R1–R9.

## Risks

- Spec area 1: `auth_url` for one object authorizes its siblings (prefix scope); covered by the R5/R7 docs and tests.
- Spec area 2: a leaked token cannot be revoked before expiry; TTL bounds (R4) and redaction (R6) are the only mitigations.
- Spec area 3: `+` for space in the `b2ContentDisposition` query follows blazer; the exact-string test in R5 pins the choice.

## Done — green condition (ALL hold before the next feature)

- `make verify` green; paste output.
- These tests pass and each FAILS when reverted: `native_url_encoding`, `native_url_uses_session_host`, `native_url_by_id`, `native_url_by_id_rejects_empty`, `auth_token_request_body_and_response`, `auth_token_lifetime_table`, `auth_url_includes_token_and_disposition`, `auth_url_rejects_crlf_disposition`, `download_token_canary_not_leaked`, `rustdoc_mentions_prefix_scope_and_bearer`, `auth_token_refreshes_once_on_401`, `auth_token_missing_capability_unauthorized`, `built_urls_never_contain_session_token`.
- A `.changes/unreleased` changie fragment added.
- The demo stub `../rust-sdk-demo/src/capabilities/urls_native_download.rs` filled; `cargo run` (simulator) reports `urls-native-download` PASS (not PENDING).


## If the green condition fails

If not green after 3 attempts: file issue "urls-native-download: <blocker>", mark the stub Skipped with the link, continue.

## Conformance subchecks (Rust demo), TDD

Fill `../rust-sdk-demo/src/capabilities/urls_native_download.rs` with a thorough set of named subchecks via the shared
`Checks` harness (`Checks::new("urls-native-download")`, then `.check(name, || async { … }).await` per case) — **one per
behavior, edge (nil vs empty, clearing, filters, boundaries) and error path this capability's spec lists**,
covering as many client-facing possibilities as it has. The blazer demo runs 7–15 per capability; aim for
comparable breadth. **TDD:** write each subcheck first so it fails against the unimplemented code, then
implement, then green. **If you see conformance cases beyond what the spec enumerates — more real client
usage worth exercising — add them.** What each subcheck asserts comes from this capability's Rust spec
(which encodes the deliberate differences from blazer), not blazer's Go.

This capability's **Done** condition is extended: `cargo run` in simulator mode reports `urls-native-download` with
**every** subcheck `PASS` (not a single stub flip). The existing `MockTransport` unit tests remain required alongside this simulator-backed demo.
