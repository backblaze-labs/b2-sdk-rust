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
(`tests/fixtures/v4/`); the seam it plugs into is `foundation/transport-auth`.

## What it does
Provides `Simulator`, an `HttpTransport` that answers a subset of `/b2api/v4/` calls from in-memory state and the
verbatim v4 fixtures: `b2_authorize_account`, `b2_create_bucket`, `b2_list_buckets`, `b2_delete_bucket`,
`b2_get_upload_url`, `b2_upload_file`, the large-file upload calls, by-name download (including ranges),
`b2_list_file_names` and `b2_delete_file_version`. It supports `seed`, inspection of buckets and recorded calls,
and optional scripted failures.

## What it does not do
No credential or capability enforcement; no encryption, Object Lock, replication, CORS, lifecycle or
download-authorization signature behavior; no real network. It does not replace live verification, and a passing
simulator test says nothing about those behaviors. It is not the standalone simulator of any integration harness.

## Limits & caveats
Subset only. Unsupported v4 endpoints return HTTP 501 with a B2-shaped error body; unimplemented endpoint paths
return 404. At first release these include hide, by-ID download, key CRUD, download authorization, notification
rules, file-lock updates, copy/compose-copy, and `list_unfinished_large_files` / `list_parts` (so resume is not
exercisable). Do not report an example as verified because a simpler transfer passed. Behind the `simulator`
cargo feature (on in dev-dependencies). Not for production use; the host allowlist override it needs is the
`danger_`-prefixed builder from `foundation/transport-auth` (R6).

## Requirements

- **R1.** `Simulator` MUST implement `HttpTransport` and let `Client::new(key_id, key, opts)` authorize against it
  with any non-empty credentials, returning a fixture-shaped nested `apiInfo.storageApi` session. — Verify:
  `client_authorizes_against_simulator` using the v4 authorize fixture.
- **R2.** A simple upload followed by a by-name download MUST round-trip the exact bytes, including SHA-1 and
  content-length headers. — Verify: `upload_then_download_round_trips_bytes`.
- **R3.** Multipart upload (start, part URL, parts, finish) MUST assemble the file and return the large-file
  response shape (`contentSha1: none`); ranged download MUST return 206 with a correct `Content-Range`. —
  Verify: `multipart_and_range_download`.
- **R4.** Listing MUST return names in lexicographic order with `nextFileName` null on the last page and honor
  `maxFileCount`; deletion MUST remove the version. — Verify: `list_paginates_and_delete_removes`.
- **R5.** Unsupported v4 endpoints MUST return 501 with a B2-shaped JSON error and be recorded in `calls()`;
  they MUST NOT return success. — Verify: `unsupported_endpoint_returns_501_and_is_recorded`.
- **R6.** The simulator MUST NOT enforce credentials or capabilities, and the docs MUST state so. — Verify:
  `wrong_key_still_authorizes_documented_non_enforcement` (asserts the documented behavior).
- **R7.** `seed(bucket)` and `buckets()` / `calls()` MUST allow setup and inspection; `calls()` MUST count each
  endpoint hit. — Verify: `seed_buckets_and_calls_inspection`.
- **R8.** Scripted failures (`with_failures`: match endpoint, status, body, Nth call) MUST let tests drive the SDK
  retry and refresh paths deterministically. — Verify: `scripted_503_then_success_exercises_retry`.
- **R9.** All fixture-backed responses MUST deserialize with the SDK's own wire types, so a fixture or type drift
  fails a test. — Verify: `every_fixture_response_parses_with_core_types`.
- **R10.** The simulator MUST be thread-safe and usable from concurrent tasks without data races. — Verify:
  `concurrent_uploads_to_simulator` (tokio multi-thread, 16 tasks).

## Design

`Simulator` is `Clone` over `Arc<Mutex<State>>` (buckets, objects keyed by bucket and name, in-progress large
files, a call log, a failure script). It implements the `HttpTransport` trait: `send(Request) -> Response` parses
the path (`/b2api/v4/<operation>`), dispatches to a handler table, and builds responses from fixture templates
loaded with `include_str!` from `tests/fixtures/v4/`. Upload and download URLs it issues point back at the
simulator's own pseudo-host so the real client code adopts and uses them; the host allowlist is relaxed only
through the `danger_` builder. Unknown operations hit a fallback returning 501. The module sits in
`src/transport/simulator.rs` behind the `simulator` feature.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Offline, no credentials, real SDK paths | R1, R2, R3 |
| Unsupported endpoints fail loudly | R5 |
| No policy or credential enforcement (stated) | R6 and Limits & caveats |
| Fixtures stay in sync with wire types | R9 |
| Usable for retry and refresh tests | R8 |
| Thread-safe | R10 |

## Open questions from the intent

- Feature gating: resolved — a `simulator` cargo feature, enabled for dev builds. (Limits & caveats)
- Fault injection: resolved — a minimal `with_failures` hook is included. (R8)

## Areas of concern

1. Drift: a simulator that is more lenient than B2 hides real bugs. Owner: Applied AI. Mitigated by R5, R6, R9
   and by keeping live verification in CI.
2. Scope creep toward a full B2 clone. Owner: Applied AI. Subset is explicit and growth needs a spec change.
