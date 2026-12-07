---
type: Spec
title: "Single-request file upload"
description: "Numbered requirements and design for b2_get_upload_url and b2_upload_file with SHA-1, no chunked encoding and upload-URL renewal."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-upload/intent.md
---

# Spec: Single-request file upload
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `files.upload`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: a disposable upload returned the expected name, bucket, length, type,
action, and verified SHA-1. Replay and fault-injected retries remain offline coverage.
[Demo evidence](../../live-verification.md#files-and-native-urls).

## What it does
Uploads a known-length file at or below the threshold in one `b2_upload_file` request after obtaining
an upload URL and token from `b2_get_upload_url`. It sends the name and custom file information
percent-encoded, an exact `Content-Length` and the body SHA-1, renews the upload URL on a retryable
failure, and returns the created file version. Above the threshold it delegates to sequential multipart;
unknown-length sources delegate to bounded slab-based upload, choosing a single request for one slab or
less and multipart for longer streams. A source read error cancels an unfinished large file best-effort.

## What it does not do
No parallel parts (`large-concurrent-parts`) or resume (`large-resume`); no server-side encryption logic
beyond passing the headers defined by `enc-sse-b2` and `enc-sse-c`; no progress callback
(`client-progress`); no directory sync. The complete multipart and incremental capability requirements
remain owned by their Wave 2 specifications.

## Limits & caveats
A single request carries at most 5 GB. The SDK threshold defaults to the recommended part size from
authorize (100 MB if unknown), with a 5 MB minimum. File name is at most 1,024 bytes of UTF-8; name plus
all `X-Bz-Info-*` values at most 7,000 bytes (2,048 with SSE-B2, SSE-C or Object Lock), and at most 10 file info entries
(including SDK-written `large_file_sha1` and `src_last_modified_millis`). Chunked transfer encoding
is rejected by B2, so the length must be exact. B2's published HTTP header limits additionally count
encoded header names and, for the 7,000-byte limit, framing; the SDK applies that stricter wire limit
before sending. See [B2 file information and HTTP header size limits](https://www.backblaze.com/docs/cloud-storage-file-information). A non-replayable body is not retried automatically.
Upload URLs and tokens are single-purpose: one in-flight upload per URL.

Sources: Core SDKs page §9 (checksums, retry counts), the Go SDK usage guide "Upload files" and "Stream
uploads" (`Object.NewWriter`, `ChunkSize`), wire rules for names, info, sizes and chunked encoding. Where
the research and the Core SDKs page disagree, the Core SDKs page wins.

Verified against blazer: `X-Bz-File-Name`, `X-Bz-Info-<k>`, `Content-Type`, exact `Content-Length` and
`X-Bz-Content-Sha1` headers (`base/base.go` `UploadFileWithSSEC`); 5 GB part cap (`base/base.go:1583`); at most 10
file info entries (`b2/b2.go:704`, `b2/writer.go:552`); a single upload when the size is at most `ChunkSize`
(`b2/writer.go:63-70`); the URL pool takes a URL back only after success (`b2/writer.go:383-391`). Blazer
silent or different, kept as recommendations: blazer's threshold is a fixed `ChunkSize` default of 1e8, while the
Core SDKs page (this spec) uses the recommended part size; blazer escapes with `url.QueryEscape` (space becomes
`+`, `/` kept, `base/strings.go:22`) while this spec sends `%20` per the Core SDKs page and keeps `/` literal.

## Requirements

- **R1.** `files().upload(bucket_id, name, body, options)` MUST call `b2_get_upload_url`, then POST the
  body to the returned `uploadUrl` with `Authorization: <uploadAuthorizationToken>`, and return the
  created file version (`fileId`, `fileName`, `contentSha1`, `contentLength`, `fileInfo`). — Verify:
  unit test `upload_small_file_returns_version` against a verbatim v4 fixture on the mock transport.
- **R2.** The request MUST carry an exact `Content-Length` and MUST NOT use chunked transfer encoding;
  a known-length body read in one pass MAY be sent with `X-Bz-Content-Sha1: hex_digits_at_end` (40-byte
  lowercase hex SHA-1 appended, `Content-Length = len + 40`; blazer `b2/buffer.go` `nonBuffer`, `base/base.go`
  `UploadPart`). A body whose length is unknown MUST NOT be sent in a single HTTP request until buffering establishes its length (see R8). — Verify: `upload_small_file_returns_version` and
  `upload_hex_digits_at_end_appends_sha1` assert headers and trailing bytes on the mock transport.
- **R3.** The SDK MUST send `X-Bz-Content-Sha1` computed over the body (or `hex_digits_at_end` as in R2)
  and MUST fail with `ChecksumMismatch` if B2 reports `bad_request` (400) for a SHA-1 mismatch, without a
  silent retry (blazer treats 400 as non-retryable, `base/base.go` `Action`, with one exception: the 400
  "more than one upload using auth token" takes a new upload URL). — Verify: `upload_small_file_returns_version` and `upload_token_conflict_renews_and_checksum_error_does_not`.
- **R4.** The file name MUST be validated as UTF-8 and at most 1,024 bytes and sent percent-encoded in
  `X-Bz-File-Name` (`%20` for space); each file info entry MUST be sent as percent-encoded
  `X-Bz-Info-<name>`. — Verify: `upload_percent_encodes_metadata_values`, `upload_percent_encodes_metadata_names`, and `upload_name_codec_round_trips_utf8`, a property test
  that the codec round-trips arbitrary UTF-8 names up to 1,024 bytes.
- **R5.** The SDK MUST reject, before any network call, a name plus file info above 7,000 bytes (2,048
  when SSE-B2, SSE-C or Object Lock is set), or more than 10 file info entries, with `InvalidConfig`. — Verify: `upload_validates_encoded_info_limits_before_network` at the
  7,000 and 7,001 byte boundaries and the 2,048 and 2,049 byte SSE-C boundaries and 10 versus 11 entries; the mock records zero
  requests. SSE-B2 uses the same secure limit; `sse_b2_rejects_oversized_file_info_before_upload_or_start` checks both upload paths.
- **R6.** On a retryable upload failure (408, 500, 502, 503, 504, a 401 on the upload token, network error,
  `service_unavailable` for an upload; blazer `base/base.go` `Action` returns `AttemptNewUpload` for these on
  `b2_upload_file` and `b2_upload_part`) the SDK MUST discard the upload URL, obtain a new one with `b2_get_upload_url` (at most
  5 attempts) and retry the body, up to 20 tries total, and MUST NOT call `b2_authorize_account`. A 429
  MUST wait for `Retry-After` and retry under the same tries budget (blazer retries 429 in place, not via a new
  URL). The 20 tries and 5 URL attempts come from the Core SDKs page (blazer allows 5 reuploads, so 6 attempts,
  `base/base.go` `MaxReuploads`; recommendation, blazer differs). — Verify:
  `upload_503_fetches_new_url_without_reauthorize` counts authorize calls (0) and URL fetches, and
  `upload_401_renews_upload_token_without_reauthorizing`.
- **R7.** Automatic retry MUST occur only if the body is replayable (bytes, or a seekable file reopened or
  rewound); a non-replayable stream failure MUST return a non-retryable error naming the cause.
  Single-pass multipart sources without a supplied digest are not rejected or replayed; see §D7. —
  Verify: `upload_non_replayable_fails_once_even_on_retryable_status` asserts exactly one attempt.
  Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D7.
- **R8.** When the body size is known and above the single-upload threshold (recommended part size,
  100 MB if unknown, never above 5 GB), the call MUST delegate to `large.multipart`; a size at or below
  the threshold MUST use a single request; a body of unknown length MUST be delegated to
  `large.unbound_incremental`. — Verify: `upload_known_length_threshold_boundary` and `unknown_length_stream_dispatches_single_and_multipart_at_threshold` at threshold and
  threshold + 1 asserts which path the mock transport sees (a size exactly at the threshold is a single upload,
  blazer `b2/writer.go:63-70`). For multipart sources without a supplied checksum, prehash replayable
  sources; omit the metadata for single-pass sources and report verification unavailable.
  Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D7.
- **R9.** The upload URL host MUST be validated as in `transport-auth` R6 before the token is sent, and
  credentials and upload tokens MUST NOT appear in `Debug`, `Display` or error strings. — Verify:
  `upload_rejects_lookalike_host_before_sending_token` and the shared secret-canary test extended to upload errors.
- **R10.** The returned future MUST be `Send`, and dropping it MUST cancel the in-flight request without
  leaving a reusable upload URL in the pool. — Verify: `upload_drop_discards_the_inflight_url_and_future_is_send`.

## Design

`files().upload` validates its bucket id, name, `UploadBody`, content type, file info, and optional
encryption before using the shared retry executor from `foundation/errors-retries`. An
`UploadBody` trait exposes `len() -> Option<u64>`, `replayable()`, and a fallible `open()` returning a
stream of `Result<Bytes, std::io::Error>`; `Bytes` and `File` implementations compute SHA-1 in one pass over the stream (a known-length file is
sent once with `hex_digits_at_end` and reopened and re-hashed on retry; a `Bytes` body sends the header SHA-1).
Unknown-length sources are delegated to bounded slabs before any single HTTP request.

An upload-URL pool keyed by bucket holds at most one idle URL per in-flight slot; a URL is returned to the
pool only after a successful upload and is dropped on any failure. Name and info encoding use the
core-types codec; the size check runs before the first request. Above the threshold the call constructs a
`large.multipart` job with the same attributes. Code lives in `src/files/upload.rs`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| At most 5 GB single request; threshold | R8 |
| Exact `Content-Length`, no chunked encoding | R2 |
| Name at most 1,024 bytes, percent-encoded; info limits | R4, R5 |
| No `b2_authorize_account` on upload failure | R6 |
| Retry only replayable bodies | R7 |
| §9 retry and timeout defaults | R6 (20 tries, 5 URL attempts), no whole-call timeout |
| Credential and token hygiene, host allowlist | R9 |

## Open questions from the intent

- Upload endpoint host policy: Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D1.

- Body type: resolved, `UploadBody` trait with a `replayable()` accessor (R7, Design). This is a Rust API design. Replayability checks remain offline coverage.
- Single-pass multipart checksum and buffering: Resolved: see
  `docs/exec-plans/active/rust-sdk-build/decisions.md` §D7. Unknown-length streams use bounded slabs.

## Areas of concern

1. Silent name corruption from wrong percent-encoding of spaces or non-ASCII. Owner: Applied AI. Covered by
   R4's example and property tests.
2. Reusing an upload URL after a failure can send a token to a poisoned pod. Owner: Applied AI. Covered by
   R6 and R10.
3. Threshold drift between this capability and `large-multipart` part sizing. Owner: Applied AI. Both read
   the same session part-size value; covered by R8.
