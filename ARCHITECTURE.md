---
type: Library
title: B2 SDK for Rust architecture
description: Module responsibilities and dependency boundaries for the async Backblaze B2 Native API client.
resource: https://github.com/backblaze-labs/b2-sdk-rust/tree/main
tags: [architecture]
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# B2 SDK for Rust architecture

`b2-sdk` is an async Rust client for the [Backblaze B2 Native API](https://www.backblaze.com/apidocs/introduction-to-the-b2-native-api)
(`/b2api/v4/`) built on `tokio` and `reqwest`. The feature specs use the Go SDK
([`blazer`](https://github.com/Backblaze/blazer)) and the Python SDK as references.

The [feature specs](docs/product-specs/) describe each capability and link to the
[recorded live evidence](docs/product-specs/live-verification.md).

## Feature availability

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

This applies to the file APIs (including Object Lock on file versions), keys, native download
URLs, file encryption, transfer progress, directory sync, notifications, and the typed bucket
CORS, lifecycle, retention, and replication APIs. Client construction, authorization, session
persistence, and basic bucket CRUD are available without the preview feature.
The file and upload wire modules and the upload and multipart finish retry helpers are also Preview.
Generic retries and HTTP transport remain available by default. The `simulator` feature exposes
the offline test transport separately and keeps its file wire representation internal.

## Design decisions (locked)

| Decision | Choice | Source |
| --- | --- | --- |
| API | B2 Native API `/b2api/v4/` only | Core SDKs page §1; Go/Python are Native-API SDKs |
| Async | `tokio` core, async-first; a blocking facade is a later feature | async Rust norm; reqwest is tokio-based |
| HTTP/TLS | `reqwest` and a raw-path Hyper client behind `HttpTransport`; `rustls` default | testable transport seam, like blazer's |
| Concurrency | `Client` is `Clone` + `Send` + `Sync`, cheap (`Arc<ClientInner>`), concrete (no type params) | Rust API Guidelines |
| Errors | one public `Error` (boxed inner) with classification accessors; no third-party error in the public API | — |
| Secrets | keys and tokens in redacting wrapper types; headers marked sensitive; `#![forbid(unsafe_code)]` | AGENTS.md |
| Defaults | retry/backoff/page-size/part-size follow the Core SDKs page §9 (Go/Python), not external research where they conflict | Core SDKs page §9 |

## Module map

A request moves from a domain sub-client, through the operation executor (retry + auth), the transport
seam, to B2. Login runs on the side and supplies the token and endpoints every request needs.

| Path | Responsibility |
| --- | --- |
| `src/lib.rs` | Crate root; re-exports the public surface; crate-wide lints. |
| `src/client.rs` | `Client` (`Arc<ClientInner>`), construction/authorize, cheap clone, the `client.buckets()` / `client.keys()` / `client.files()` domain sub-client accessors. |
| `src/auth/` | `b2_authorize_account`, the cached `AuthSession` (token, `apiUrl`, `downloadUrl`, part sizes, allowed), and the coalesced single-refresh 401 gate. |
| `src/transport/` | The `HttpTransport` trait (the test seam), the `reqwest` backend (User-Agent, timeouts, no redirects, host allowlist), and an in-crate mock/simulator. |
| `src/retry/` | The operation-level retry executor (`mod.rs` with the `run` / `run_upload` / `run_finish` loops, `policy.rs` for defaults and backoff arithmetic, `clock.rs` for the injectable `Sleeper`): idempotency-aware retries, backoff + jitter, `Retry-After`, and upload-URL renewal (never account re-login on upload failure). |
| `src/error.rs` | The public `Error`, its `ErrorKind`, and the classification accessors (`status`, `b2_code`, `request_id`, `retry_after`, `is_retryable`). |
| `src/types/` | ID newtypes (`BucketId`, `FileId`, …), wire request/response types (`#[non_exhaustive]`, extensible enums), and percent-encoding for `X-Bz-File-Name` / `X-Bz-Info-*`. |
| `src/buckets/` | Bucket CRUD and settings. Typed CORS, lifecycle, Object Lock default retention, notifications, and replication are preview APIs. |
| `src/keys.rs` | Preview application-key management: create (single/multi-bucket), list, delete. |
| `src/progress.rs` | Internal progress meters and callback isolation for preview transfers. |
| `src/files/` | Preview file operations, including upload, download, copy, multipart, hide, metadata, delete, retention, and legal hold. |
| `src/urls.rs` | Preview native download URLs and prefix-scoped download authorizations. |
| `src/listing.rs` | Lazy `Stream` paginators for file names, versions, parts, unfinished large files and keys. |
| `src/encryption.rs` | Preview per-file SSE-B2 and SSE-C helpers (key wrapping, MD5, headers). |
| `src/notifications.rs` | Preview inbound webhook signature verification. Notification rule configuration lives in `src/buckets/notifications.rs`. |
| `src/sync/` | Preview one-way local-directory synchronization, source identity checks, and cancellation. |
| `tests/fixtures/v4/` | Verbatim B2 v4 JSON fixtures; the guardrail that stops v2/v3 shapes being invented. |

## Dependency rules

- `src/types/` uses the root `Error` for constructor validation. It has no dependency on feature operations; everything may depend on its value types.
- `src/transport/`, `src/error.rs`, `src/retry.rs`, `src/auth/` form the foundation; feature modules
  (`buckets`, `keys`, `files`, …) depend on the foundation, never on each other.
- The public API exposes concrete types only. No feature module leaks a `reqwest` or `tokio` type in a
  public signature.
- The `HttpTransport` trait is the single test seam: unit tests run against an in-memory transport with
  no sockets; wire tests exercise the real `reqwest` framing.
- A module above may be a single file or a directory as the feature's spec dictates (`buckets.rs` or
  `buckets/` with `cors.rs`, `lifecycle.rs`, …; `retry.rs` or `retry/`). Features add modules the table
  does not list — `src/codec.rs` (the `X-Bz-File-Name` / `X-Bz-Info-*` percent-encoding), `src/urls.rs`
  (native download URLs and download authorization), `src/progress.rs` — each
  introduced by its feature's plan.

## Test seam

Unit tests drive a `MockTransport` that replays scripted B2 responses from `tests/fixtures/v4/`, so a
test can assert exact method, path, headers (sensitive flags, percent-encoded names) and retry counts
without a network. Live B2 tests skip cleanly when `B2_APPLICATION_KEY_ID` / `B2_APPLICATION_KEY` are
absent. See the per-feature specs for the verification each requirement carries.
