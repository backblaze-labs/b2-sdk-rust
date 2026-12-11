---
type: Spec
title: "Offline simulator transport for tests"
description: "Numbered requirements and design for the in-crate simulator HttpTransport that replays v4 fixtures offline."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/client-simulator/intent.md
---

# Spec: Offline simulator transport for tests
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `client.simulator`.
Test infrastructure (issue #18), not a production feature. Fixtures come from `foundation/core-types`
(`src/transport/fixtures/`); the seam it plugs into is `foundation/transport-auth`.
Parity target: blazer `x/b2sim/sim.go` (package doc, `RoundTrip`, `upload`, `uploadPart`, `finish`, `list`,
`download`, `Seed`, `Buckets`, `Calls`) and `x/b2sim/sim_test.go`. Items marked "recommendation" have no blazer
counterpart.

**Evidence.** Offline by design. The live run exercised B2 separately from the simulator.
[Demo evidence](../../live-verification.md#client-behavior-and-inbound-webhooks).

## What it does
Provides `Simulator`, an `HttpTransport` that answers selected `/b2api/v4/` calls and v3 `b2_create_key`
from in-memory state and the verbatim v4 fixtures. Supported (including these operations from blazer): `b2_authorize_account`, `b2_create_bucket`,
`b2_list_buckets`, `b2_update_bucket`, `b2_delete_bucket`, `b2_get_upload_url`, `b2_upload_file`,
`b2_start_large_file`, `b2_list_unfinished_large_files`, `b2_list_parts`, `b2_get_upload_part_url`, `b2_upload_part`, `b2_finish_large_file`, `b2_cancel_large_file`,
download by name (GET and HEAD, ranges) and by ID, `b2_list_file_names`, `b2_list_file_versions`,
`b2_get_file_info`, `b2_delete_file_version`, `b2_update_file_retention`, and `b2_update_file_legal_hold`.
It supports `seed`, inspection of buckets and recorded calls, and scripted failures.

## What it does not do
`Simulator::new()` does not check application-key credentials (any non-empty Basic credentials authorize), while
`Simulator::with_credentials(key_id, key)` checks the exact Basic `keyId:key` value. Neither constructor enforces
application-key capabilities. No encryption, replication, CORS, lifecycle or real
cryptographic download-authorization signature validation; no real network. It
does not replace live verification, and a passing simulator test says nothing about those behaviors. It is not the
standalone simulator of any integration harness.

## Limits & caveats
Subset only. After valid simulator authorization, v4 endpoints not in the supported list return HTTP 501
`unsupported_operation` with a B2-shaped error body (`status`, `code`, `message`). Unfinished uploads and parts
support GET and POST, pagination, and unfinished-file information. The simulator caps unfinished listing pages
at 100, following the API parameter documentation; the API prose also mentions 1,000, so this limit needs live
confirmation. The simulator also implements v3 and v4 `b2_create_key`, v4 `b2_list_keys` and
`b2_delete_key`, with synthetic secrets returned once and deterministic pagination, plus `b2_hide_file`
with version-preserving markers, and `b2_copy_file`/`b2_copy_part` with range, metadata and
customer-key validation; synthetic download grants also enforce bucket, prefix, expiry and a disposition
when one was bound at issuance. An unbound grant can use a response disposition override. Notification-rule calls
store and validate bucket rules without delivering webhooks. Uploads, copies, and multipart starts apply explicit and bucket-default retention and legal holds; multipart completion preserves them. Default years use 365 days as in the sibling simulator; live B2 year-boundary behavior remains unverified. Retention and legal-hold updates retain exact-version state. Retention updates enforce the documented transition rules even for expired settings, matching the sibling simulator; deletion respects active retention and legal holds. Live B2 behavior for expired-setting updates remains unverified. For active settings, the [live verification](../../live-verification.md#object-lock-and-notifications) run observed HTTP 403 `access_denied` on compliance shortening and HTTP 401 `access_denied` on deletion under compliance retention or legal hold. These are live service observations, separate from simulator fixtures. This models key management
but does not enforce key capabilities. Other paths outside `/b2api/v4/` return 404 `not_found`.
Account, whole-file upload, and part-upload endpoints use distinct tokens; a token of the wrong kind returns 401.
A name download may instead use a valid synthetic download grant. Authorize without valid HTTP Basic returns 401
`unauthorized`. The simulator rejects an unsupported HTTP method for a modeled endpoint. Every request, including rejected and unsupported ones,
is counted in `calls()`. Do not report an example as verified because a simpler transfer passed. Behind the
`simulator` cargo feature (simulator-only; on in the crate's own tests and in `--all-features` CI).
Not for production use; the host allowlist override it needs is the `danger_`-prefixed builder from
`foundation/transport-auth` (R6), since its URLs use `http://b2sim.invalid`.

## Requirements

- **R1.** `Simulator` MUST implement `HttpTransport`; `new()` accepts any non-empty HTTP Basic credentials for
  existing tests, and `with_credentials(key_id, key)` requires the exact base64 `keyId:key` pair. Authorization
  returns a fixture-shaped nested `apiInfo.storageApi` session (`absoluteMinimumPartSize` 5,000,000,
  `recommendedPartSize` 100,000,000, an account token, `allowed.buckets` and `allowed.namePrefix` null).
  — Verify: `configured_simulator_authorization_wire_response`, `simulator_rejects_swapped_basic_credentials`, `configured_simulator_client_checks_credential_order`.
- **R2.** A simple upload followed by a by-name download MUST round-trip the exact bytes, including SHA-1,
  content-length, `X-Bz-File-Id`, `X-Bz-File-Name` and `X-Bz-Info-*` headers; an upload whose `X-Bz-Content-Sha1`
  (or `hex_digits_at_end` trailer) does not match MUST fail with 400. Uploads MUST supply `Content-Type` and an
  exact `Content-Length`; a missing or mismatched field MUST fail with 400. A by-ID download MUST return the pinned
  version, including an older one. — Verify: `upload_then_download_round_trips_bytes`,
  `sha1_mismatch_is_rejected`, `download_by_id_keeps_historical_version`.
- **R3.** Multipart upload (start, part URL, parts, finish) MUST assemble the file and return the large-file
  response shape (`contentSha1: none`); start MUST supply `contentType` and parts MUST supply an exact
  `Content-Length`. A part number outside 1 to 10,000, or a finish with fewer than 2 parts, a
  missing or mismatched part hash, or a non-final part under 5,000,000 bytes, MUST fail with 400 and leave the large
  file unfinished; `b2_cancel_large_file` MUST discard it; a ranged download MUST return 206 with a correct,
  end-clipped `Content-Range` (`bytes start-end/total`) and an unsatisfiable range MUST return 416
  `range_not_satisfiable`. — Verify: `multipart_and_range_download`, `multipart_limits_are_enforced`.
- **R4.** Listing MUST return names in lexicographic order (versions newest first per name), `b2_list_file_names`
  MUST return one entry per name, `nextFileName` MUST be null on the last page, and `maxFileCount`, `prefix`,
  `delimiter` and the start cursors MUST be honored; deletion MUST remove the version. — Verify:
  `list_paginates_and_delete_removes`.
- **R5.** Unsupported v4 endpoints MUST return 501 `unsupported_operation` with a B2-shaped JSON error naming the
  endpoint and be recorded in `calls()`; they MUST NOT return success. Paths outside `/b2api/v4/` MUST return 404
  `not_found`, except for supported v3 `b2_create_key`. — Verify:
  `unsupported_endpoint_returns_501_and_is_recorded` (including unknown operations), `non_v4_path_returns_404`.
- **R6.** `new()` MUST remain credential-permissive, `with_credentials()` MUST check the configured key pair,
  and neither constructor enforces application-key capabilities. Account, whole-file upload, and part-upload
  calls MUST use their respective token kinds (or a scoped synthetic grant for a name download).
  — Verify: `wrong_key_still_authorizes_documented_non_enforcement`,
  `configured_simulator_rejects_account_token_for_file_upload`,
  `configured_simulator_rejects_account_token_for_part_upload`,
  `missing_token_is_rejected_with_401`, `simulator_download_token_is_bound_to_bucket_and_prefix`,
  `simulator_download_token_enforces_expiry_disposition_and_read_methods`.
- **R7.** `seed(bucket)` (idempotent by name, returns the id), `buckets()` (sorted names) and `calls()` (a snapshot
  map of endpoint name to count, keyed `b2_upload_file`, `b2_upload_part` and `b2_download_file_by_name` for the
  upload and download paths) MUST allow setup and inspection. — Verify: `seed_buckets_and_calls_inspection`.
- **R8.** Scripted failures (`with_failures`: match endpoint name, status, B2-shaped body, Nth call) MUST let tests
  drive the SDK retry and refresh paths deterministically; a scripted failure replaces the normal response and is
  still counted in `calls()` (simulator-only). — Verify: `scripted_503_then_success_exercises_retry`,
  `scripted_401_expired_token_exercises_refresh`.
- **R9.** All fixture-backed responses MUST deserialize with the SDK's own wire types, so a fixture or type drift
  fails a test. The simulator MUST construct response JSON independently of the SDK response serializers.
  — Verify: `every_fixture_response_parses_with_core_types` and the simulator wire-response tests.
- **R10.** The simulator MUST be thread-safe and usable from concurrent tasks without data races; the state lock
  MUST NOT be held while reading a request body or across an await. — Verify: `concurrent_uploads_to_simulator`
  (tokio multi-thread, 16 tasks).
- **R11.** Bucket create/update MUST reject a duplicate name with 409 `duplicate_bucket_name`, an unknown bucket id
  with 400 `bad_bucket_id`, a stale `revision` on update, and deleting a bucket that still holds files or an
  unfinished large file MUST fail, preserving the files. — Verify: `bucket_error_responses_match_b2_shape`.

## Design

`Simulator` is `Clone` over `Arc<Mutex<State>>` (buckets, versions keyed by bucket, in-progress large files, a call
counter, a failure script). It implements the `HttpTransport` trait: `send(Request) -> Response` reads the body
first, then takes the lock, counts the call, maps the path to an operation name (`/upload/file/` to
`b2_upload_file`, `/upload/part/` to `b2_upload_part`, `/file/` to `b2_download_file_by_name`, otherwise
`/b2api/v4/<operation>`), checks the failure script, then dispatches to a handler table, building responses from
fixture templates loaded with `include_str!` from `src/transport/fixtures/`. Upload and download URLs it issues point
back at `http://b2sim.invalid` so the real client code adopts and uses them; the host allowlist is relaxed only
through the `danger_` builder. Unknown operations hit a fallback returning 501. The module sits in
`src/transport/simulator.rs` behind the `simulator` feature (`cfg(any(test, feature = "simulator"))`); integration
tests declare `required-features = ["simulator"]`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Offline, no credentials, real SDK paths | R1, R2, R3 |
| Unsupported endpoints fail loudly | R5 |
| No capability enforcement; optional credential check | R6 and Limits & caveats |
| Multipart limits like B2 | R3 |
| Fixtures stay in sync with wire types | R9 |
| Usable for retry and refresh tests | R8 |
| Thread-safe | R10 |

## Open questions from the intent

All resolved.
- Feature gating: a `simulator` cargo feature, on for the crate's own tests and `--all-features` CI; blazer has no
  gate (recommendation). (Limits & caveats)
- Fault injection: a minimal `with_failures` hook is included; blazer has none (recommendation). (R8)
- Pseudo-host: `http://b2sim.invalid`, as blazer's `origin`, accepted only via the `danger_` builder. (R1)

## Areas of concern

1. Drift: a simulator that is more lenient than B2 hides real bugs. Owner: Applied AI. Mitigated by R5, R6, R9
   and by keeping live verification in CI.
2. Scope creep toward a full B2 clone. Owner: Applied AI. Subset is explicit (the blazer list) and growth needs a
   spec change. Covered by R5.
3. The scripted-failure hook is not in blazer, so its behavior is unchecked against a reference. Owner: Applied AI.
   Covered by R8's tests, which assert only SDK behavior, not B2 behavior.
