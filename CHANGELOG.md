# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Release preparation and signing instructions are in [RELEASE.md](RELEASE.md).

## [Unreleased]

Unreleased entries live in [`.changes/unreleased/`](.changes/unreleased/) until the next release. Add one with `make changelog-new` (see [CONTRIBUTING.md](CONTRIBUTING.md#changelog-entries)).

## [0.1.0] - 2026-12-11

### Added

- Add annotated release tags, version checks, and a publish rehearsal with explicit human enablement for crates.io uploads.
- Add typed bucket Object Lock defaults and guarded enablement.
- Add revision-guarded replication setup and status helpers for source and destination buckets.
- Verify and parse signed B2 event notification webhooks with bounded input.
- Add hide markers and exact-name reveal without deleting uploaded versions.
- Add typed bucket replication configuration with revision-guarded partial updates.
- Add redacted bucket notification rules and process-local update coordination.
- Add the core types foundation - ID newtypes, SHA-1 digest, extensible enums, v4 wire types with fixtures, and the X-Bz-File-Name / X-Bz-Info-* percent-encoding codec.
- Add the HttpTransport seam and the in-crate offline Simulator (behind the simulator feature) that answers a subset of /b2api/v4/ from memory.
- Add the transport and authorization foundation - the async Client with b2_authorize_account, a shared cached session, the coalesced single-refresh 401 gate, https host validation, a redacting credential wrapper, the reqwest/rustls backend, and in-memory and file-backed session stores.
- Add the errors-and-retries foundation - a single public Error with a boxed inner (one pointer wide), a non_exhaustive ErrorKind, and classification accessors (status, b2_code, request_id, retry_after, is_retryable) over a preserved source chain; and the operation-level retry executor with exponential backoff (1s base, 64s cap, +/-10% jitter), Retry-After handling clamped to 64s, idempotency-aware retries, upload-URL renewal instead of re-login, and b2_finish_large_file timeout reconciliation.
- Add bucket CRUD - client.buckets() with create (idempotent on name, reporting existed), list (type/name/ID filters, per-bucket requests for restricted keys), get, update (nil keeps, empty clears, optional ifRevisionIs with a distinct conflict error) and delete, plus Error::is_conflict and Error::is_not_found.
- Simulate per-file legal-hold updates for offline development.
- Add opt-in multipart resume with verified reusable parts, safe settings checks, and caller-assigned SSE-C key identifiers; conflicting caller key-ID metadata is rejected.
- Add one-way local directory synchronization with bounded uploads, comparison modes, dry runs, partial results, and cooperative cancellation.
- Simulate per-file retention updates and their transition rules for offline development.
- Simulate unfinished-upload and part listings for offline resume workflows.
- Enforce retention and legal-hold protections on simulator file deletion.
- Simulate bucket notification rule management for offline development.
- Model application-key creation, listing, and deletion in the offline simulator.
- Delete a single file version with explicit governance-bypass opt-in and classified refusal errors.
- Add sequential large-file composition from copied ranges and streamed upload parts, with bounded spooling and cleanup.
- Add application key creation, paginated listing and deletion with redacted secrets and locally validated lifetime and scope options.
- Model hide markers and version visibility in the offline simulator.
- Model server-side file and multipart copy in the offline simulator.
- Model scoped download authorization in the offline simulator.
- Support application keys scoped to multiple bucket IDs, with validated scopes and v3 single-bucket compatibility.
- Add lazy file-name and version listing with cursor pagination, prefix and delimiter filters, typed entries, and a shared page iterator.
- Add metadata lookup by file ID and exact name, preserving encryption and retention visibility without exposing customer keys.
- Set and inspect per-file Object Lock retention with explicit unreadable state and safe validation.
- Update and inspect per-file legal holds while preserving unreadable hold states.
- Allow explicitly requested governance bypass on per-file retention updates.
- Stream file downloads by name with validated byte ranges, checksum verification, and resumable transfers.
- Build native download URLs and issue redacted, prefix-scoped download authorizations.
- Download exact file versions by ID with streaming ranges and customer-managed encryption keys.
- Download a pinned file version concurrently in bounded, ordered ranges with checksum verification.
- Copy file versions and large-file parts server-side with explicit metadata and SSE-C re-keying.
- Configure bucket CORS with typed rules, validation and keep-or-clear updates.
- Configure bucket lifecycle rules with validation and loss-aware typed updates.
- Upload replayable and single-pass files and streams with validated upload endpoints, per-part SHA-1 checksums, URL renewal, and sequential multipart transfers. Single-pass multipart uploads without a supplied whole-file SHA-1 omit it and report whole-file verification unavailable.
- Configure multipart part size and single-upload threshold, with local validation before upload requests.
- Add SSE-B2 encryption options for uploads, copies, and bucket defaults, with typed read-back metadata.
- Upload multipart parts concurrently with configurable bounds, ordered finish checksums, source backpressure, and cancellation of in-flight tasks.
- Add keyed HEAD metadata reads and simulator enforcement of customer-key checksums and matching keys.
- Accept unknown-length byte streams through a one-shot upload source with bounded slabs and explicit whole-file verification status.
- Add per-transfer progress callbacks for uploads, downloads, and parallel downloads with retry-aware byte accounting.
- Declare Rust 1.88.0 as the minimum supported Rust version and check it in CI.

- Add a full Rust SDK usage guide and compiled workflow examples.

### Changed

- Error conversions sanitize SDK diagnostic text while preserving caller-provided typed source chains. Custom transport failures expose a fixed diagnostic and their outcome classification.
- Document that retrying a replayable whole-file upload after an unknown outcome may create an extra stored version, and explain how to find and remove duplicates.
- An ambiguous large-file finish reconciled from stored metadata still succeeds but reports whole-file verification as Unavailable.
- **Breaking:** The earlier Wave 2 transport change classifies post-connect reqwest failures from buffered requests and streaming uploads, including response-body read failures on those paths, as ErrorKind::Timeout instead of ErrorKind::Transport. Non-idempotent calls do not retry these errors because the request may already have reached B2. Custom transports can signal the same classification with TransportError::outcome_unknown.
- **Breaking:** Server-side copy rejects an explicit SSE-C replacement key ID that conflicts with the destination configuration. Set the matching ID on the destination key or remove the replacement metadata entry. This avoids silently removing the caller's label or retaining a stale ID.
- **Breaking:** Custom SessionStore implementations must migrate load and save to Result and implement clear. Client construction via Client::new rejects unsafe Unix cache modes: use a dedicated 0700 parent and 0600 file. Construction I/O errors are returned; refresh failures are reported as warnings.
- Trust HTTPS endpoints on backblaze.com and backblazeb2.com, including their subdomains, while rejecting invalid ports and redirects.
- Preserve dot segments and empty path segments in file names when constructing native URLs and sending name downloads.
- **Breaking:** UploadUrlResponse now exposes its authorization token as Secret<String> and no longer implements Serialize, preventing accidental credential disclosure. Ship this change only in the next SemVer-breaking release. Migrate token access to authorization_token.expose() only when sending a request; do not serialize the response.
- **Breaking:** Bucket.default_server_side_encryption now returns typed Encryption values; configure BucketCreate defaults with DefaultServerSideEncryption::sse_b2(). Encryption metadata now has a typed encryption field; mode and algorithm remain available but are deprecated. BucketUpdate now has a default_server_side_encryption field; start from BucketUpdate::default() and assign the fields you need.
- **Breaking:** Authorized download URLs now take a BucketRef instead of separate bucket ID and name. Obtain it with Bucket::bucket_ref or Client::allowed_bucket_ref.
- Release tags no longer need to be signed; the release workflow verifies an annotated tag, main ancestry, version and release notes, and the maintainer signer list is removed.
- Clarify that applications own audit logging for explicit governance bypass requests.
- Session refresh now continues after cache clear or save failures; drain Client::take_persistence_warnings to observe them. FileStore clearing is best-effort and key-matched.
- **Breaking:** BucketUpdate has new fields with unstable-data-plane enabled; start from BucketUpdate::default() and assign the fields you need.
- BucketUpdate is non-exhaustive. Construct it with BucketUpdate::default() and assign public fields instead of using a struct literal.
- The file and upload wire types, upload and multipart finish retry helpers, and upload-specific retry settings and error details now require the unstable-data-plane feature. Initialize RetryPolicy with Default and assign public fields. Match CallClass with a wildcard.

- The CI coverage job enforces a line coverage floor for SDK library code, with test modules excluded.
- **Breaking:** Secret<T> now requires T: Zeroize; use owned zeroizable buffers such as String or Vec<u8> instead of &str. Secret<T> equality also requires T: AsRef<[u8]>; compare other wrapped types explicitly after expose(). ClientOptions::danger_accept_any_host() and HostPolicy::Danger are unavailable in default release builds; enable the simulator feature for an explicit test-host override. Ordinary serialization of AuthorizeAccountResponse now omits authorizationToken; read the field directly when forwarding it, and use StoredSession::to_persisted_json() to persist a session with its token in a protected store.
- Release tags require a successful full mutation-test run for the release commit.

### Fixed

- Parallel downloads resolve SHA-1 verification before returning the final chunk. A mismatch returns ChecksumMismatch in place of that chunk. Empty files are checked during setup.
- Redact credential fields and signed URL query credentials in Debug output and errors while preserving ordinary endpoint and network diagnostics. Standardize secret formatting as "[REDACTED]".
- Error::is_not_found now recognizes B2's missing application key response.
- Whole-object downloads surface an HTTP 416 range-not-satisfiable response as an error instead of returning an empty stream. Requests that sent a `Range` header are unaffected.
- Accept null optional CORS header lists in bucket responses and include decoding details in CORS errors.
- Breaking change to public authorization types: StorageApi no longer exposes capabilities or scope directly. Read capabilities, buckets, and name_prefix from storage_api.allowed, matching the B2 v4 apiInfo.storageApi.allowed response.
- SHA-1 sync reuploads files when the remote checksum is explicitly unverified. Directory sync keeps a bounded number of open handles while walking wide trees.
- Return an error when a parallel by-name download receives a 416 response for a nonempty object.
- Create Unix session cache directories atomically and restore mode 0700 after creation, even when the umask removes owner permissions. Reject existing parents with group or other access without changing their mode, and allow owner-only setgid directories. Require mode 0600 for session files and replace them atomically using a private temporary file.
- Restrict sync checksum fallback and expose uploads without verified integrity via SyncResult::unverified().
- Sequential downloads check the whole-object SHA-1 before delivering the final chunk and reject partial 206 responses to whole-object requests.
- Redact SSE-C key labels and credential-bearing file info in key, upload, copy, and file-version Debug diagnostics without changing wire metadata.
- Require a version pin for named parallel downloads and verify checksums for empty objects.
- Preserve explicit and default Object Lock settings across simulator uploads and copies.
- Stop and drain local filesystem walks and hashing before returning from a cancelled sync.
- Reject never-issued unfinished-upload cursors in the simulator while retaining cancelled cursors.
- Validate cached session identity and token avoid blocking on non-file cache paths, and recover from corrupt cached sessions during refresh.
- Preserve the source failure when replication setup partially updates the destination.
- Accept validated whole-object responses when resuming a download before its first byte.
- Keep customer-key fingerprints private and redact them from metadata diagnostics.
- Verify downloaded content against SHA-1 values reported with the unverified prefix.
- Redact unknown file listing entries in debug output while preserving their raw data.
- Redact invalid download endpoints and parallel-download target identities in diagnostics.
- Preserve the underlying B2 error when a bucket read fails during Object Lock or replication updates.
- Report the unfinished file ID when multipart cleanup fails or times out with resume disabled.
- Cancel newly started single-pass multipart uploads on failure when resume is enabled; report the unfinished file ID if cancellation fails.
- Keep rejected simulator bucket creations atomic and include folders at pagination boundaries.
- Re-upload files during SHA-1 sync when local and remote lengths differ, even if an unverified remote digest matches.
- Allow parallel downloads by name of empty files when the response has no file ID.
- Resume multipart uploads using metadata from the unfinished-file listing so B2 can reuse existing parts.
- Stop file and application-key listing when a page repeats the cursor used to request it, including pages with entries.
- Resume unencrypted multipart uploads when B2 reports a null encryption mode.
- Expose the unfinished large-file ID through `Error::orphaned_file_id()` when compose cleanup fails or times out.
- Align simulator responses for repeated hides, Object Lock refusals, and application key revocation with recorded live B2 behavior.
- Cancel unfinished large files when a start response contains a valid file ID but malformed metadata. If cancellation fails, the error exposes the unfinished file ID.
- Recover a timed-out multipart finish for a newly started upload or compose when its stored SHA-1 and length match. Keep stronger identity checks for resumed uploads, preserve the original timeout on inconclusive or 404 lookups, and avoid canceling or mislabeling a possibly finished file.
- Bound each background multipart cancellation attempt and preserve Retry-After delays without writing cleanup diagnostics to stderr.
- Stop file and key listings that receive a repeating cursor sequence with an error instead of continuing.
- Complete credential field coverage in error redaction.
- Reject incomplete parallel download chunks and require evidence of an empty object when the initial range response lacks a total.
- Bound temporary memory used while sanitizing error text.

- Make the nightly mutation gate count test-phase timeouts as caught and detect copy and parallel-download regressions.
- Reject a download resume or by-ID HEAD response that identifies a different file version.
- Rotate busy upload URLs after Retry-After, retry transient authorization failures, share failed token refreshes, use the transfer retry budget for multipart finish, and support SSE-C source and destination keys for part copies.
- Add regression coverage for credential deduplication and error diagnostic redaction.
- Reject by-ID downloads that return a different file ID, including on ranged HTTP 416 responses. Reject ranged HTTP 416 responses for offsets within the reported object length.
- Reject invalid `contentType` values in simulator copy and multipart-start requests, preventing panics on later downloads.
- Preserve the unfinished large-file ID when a sync upload is cancelled, so the orphaned file can still be cleaned up.
- Reject upload endpoints for a different bucket and successful upload responses whose content length differs from the number of bytes sent.
- Reject a compose upload-part endpoint that targets a different unfinished file before uploading.
- Replace complete FileStore session documents atomically on Windows when separate store instances save concurrently.
- Validate the multipart start destination and bound part size by the platform allocation limit.
- Ensure every Jitter seed advances, so no seed produces a stuck zero-jitter retry stream.
- Reject parallel download chunks that exceed the platform allocation limit.
- Return a serialization error for non-object replication sides instead of panicking.
- Match cached authorization sessions to both the application key ID and a SHA-256 fingerprint of the application key.
- Redact the request authorization token from streaming download error diagnostics.
- Restrict adopted endpoints to documented B2 API, download, S3, and upload-pod host patterns, and limit the permissive host override to development or explicit simulator builds.
- The client now reauthorizes at most once per API operation across retries. Control-plane API errors now redact credentials sent in the request as well as credentials found in the response.
- Reconcile unreadable multipart finish acknowledgments without cancelling a possibly committed file, and reject a conflicting service checksum. A matching service SHA-1 now verifies resumed uploads and both known- and unknown-length single-pass streams. Start metadata alone leaves resumed uploads unverified.

### Security

- Buffer API responses within an explicit SDK size bound and return over-limit responses as non-retryable errors.
- Bump serde_json to 1.0.157 to resolve RUSTSEC-2026-0649 (RawValue map deserialization skips JSON validation) and RUSTSEC-2026-0650 (stack overflow parsing Value from untrusted input).
- Redact credential fields from API error messages and credentials in client endpoint diagnostics.
If you logged client options containing credentials with an earlier release, rotate the affected keys and purge those logs.
- Omit unstructured API bodies and redact recognized credentials in error diagnostics. Preserve safe transport failure reasons and retry metadata.

[0.1.0]: https://github.com/backblaze-labs/b2-sdk-rust/releases/tag/v0.1.0
