---
type: Spec
title: "Download file content by name"
description: "Numbered requirements and design for streaming download by name, byte ranges, strict 206 validation and SHA-1 verification."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/features/files-download-content/intent.md
---

# Spec: Download file content by name
From: intent.md (Felipe Fumero). Status: ready for review.
Covers capability: `files.download_content`.

> **Preview** — requires the off-by-default `unstable-data-plane` feature; may change before release.

**Evidence.** Verified live: bytes, checksum, metadata, ranges and missing-name handling.
Exact-length corrupt-stream errors and midstream retry remain offline coverage.
[Demo evidence](../../live-verification.md#files-and-native-urls).

## What it does
Streams the currently visible version of `bucket/name` through `b2_download_file_by_name`, optionally limited
to a byte range, and exposes the response metadata (size, content type, file ID, SHA-1, file info). It
validates ranged responses strictly and verifies the SHA-1 after a complete full-object read when one is
available.

## What it does not do
No download by file ID (`files-download-by-id`), no parallel ranged download (`large-parallel-download`), no
progress callbacks (`client-progress`), no transparent decompression, no signed or token URLs
(`urls-native-download`), no local file writing helper beyond the stream.

## Limits & caveats
Range `length == 0` reads no bytes and sends no request at all (blazer `b2/reader.go` `Read` and `initFunc`:
`progressTotal == 0` returns EOF without starting a worker). A negative length reads the remainder: at offset 0
no `Range` header is sent, at offset > 0 `bytes=<offset>-` is sent (`base/base.go` `mkRange`). A large file has
`contentSha1: none`; its only whole-file checksum is the `large_file_sha1` info value, which the SDK uses in
place of `none` (`base/base.go` `newFileReader`). Verification is reported as unavailable when neither exists
or when the read was partial. A response with `Content-Encoding: gzip` is delivered as stored bytes. The
visible version can change between calls; pin by ID when that matters. A missing or unparsable
`Content-Length` is an error (`newFileReader`).

Sources: blazer `b2/reader.go`, `b2/b2.go`, `base/base.go` (`downloadFile`, `validateRangeResponse`,
`newFileReader`), `docs/b2-contracts.md` "Downloads"; Go SDK usage guide, "Download files" and range
validation; Core SDKs page §9 (20 tries for downloads, verify SHA-1 on full downloads). Where sources
disagree, blazer is the parity target and the Core SDKs page wins on retry defaults.

## Requirements

- **R1.** `files().download_content(bucket, name, opts)` MUST issue `GET {downloadUrl}/file/<bucket>/<name>`
  with the session token (raw, no scheme prefix) in `Authorization` and `Accept-Encoding: identity`, and return
  a stream of the response body plus metadata parsed from `Content-Length`, `Content-Type`, `X-Bz-File-Id`,
  `X-Bz-Content-Sha1` and `X-Bz-Info-*` (names and values percent-decoded). A status other than 200 or 206 MUST
  be classified through `foundation/errors-retries`, and a missing or invalid `Content-Length` MUST be an error
  before any byte is yielded. — Verify: `download_by_name_returns_stream_and_metadata` and
  `download_missing_content_length_errors` against a mock transport fixture.
- **R2.** The name MUST be percent-encoded per path segment, preserving `/` as separator; a space MUST encode
  as `%20`, `+` as `%2B`, and non-ASCII as UTF-8 percent escapes. (Blazer's by-name GET uses
  `url.QueryEscape` and so emits `+` for a space, while its `Object.URL` uses `PathEscape`; the Rust SDK follows
  the `Object.URL` form, `b2/b2.go` `URL`, and does not copy the `+` form.) — Verify:
  `download_name_encoding_roundtrip` with `a b+c/é.txt` asserting the exact request path
  `a%20b%2Bc/%C3%A9.txt`.
- **R3.** Range option forms: length 0 MUST return an empty stream with zero requests; a negative length at
  offset 0 MUST send no `Range` header (plain GET, expect 200); a negative length at offset > 0 MUST send
  `Range: bytes=<offset>-`; a positive length MUST send `Range: bytes=<offset>-<offset+length-1>` with the end
  computed by checked arithmetic (overflow is `InvalidConfig`); a negative offset is `InvalidConfig`. When the
  length is positive the yielded body MUST be capped at `length` bytes (`base/base.go` `downloadFile`
  `LimitReader`). — Verify: `range_header_forms` (positive, negative at 0, negative at >0, zero) asserting
  header values, absence of `Range`, and zero requests for length 0.
- **R4.** When a `Range` header was sent and the status is 200 or 206, the reply MUST be validated before any
  byte is exposed, exactly as blazer `base/base.go` `validateRangeResponse`: (a) 200 is accepted only at
  offset 0, with a parsable non-negative `Content-Length` that is `<= length` (any length when the request was
  unbounded); (b) any other case requires 206; (c) `Content-Range` MUST be `bytes <start>-<end>/<total>` with
  all three decimal integers, no `+` sign, `start == offset`, `end >= start` and `total > end`; (d) the expected
  length is `total - start`, reduced to `length` when `0 < length < total - start`; `end - start + 1` MUST
  equal it; (e) `Content-Length` MUST parse and equal it. Any violation MUST return `ErrorKind::StreamIo`
  carrying the `InvalidRangeResponse` source type (message names the method, offset and header), MUST NOT yield
  bytes, and MUST NOT be retried. — Verify: `range_validation_rejects_bad_replies` table test (200 at offset
  > 0, 200 overlong, wrong `Content-Range` start, `+` sign, `total <= end`, wrong end, missing or mismatched
  `Content-Length`, 200 with chunked/no length).
- **R4a.** An unranged initial 416 MUST return an error. A ranged by-name 416 may yield an empty stream only when the response has `Content-Range: bytes */0` or metadata reports length 0.
  — Verify: whole-object 416 rejection and parallel by-name empty-object evidence tests.
- **R5.** An `unverified:`-prefixed SHA-1 is normalized to its 40-hex digest in metadata and is still
  checked against downloaded bytes; the prefix means the service did not verify the upload. After a complete
  full-object read with a 40-hex SHA-1 available, the SDK MUST compare the
  incrementally computed SHA-1 and return `ErrorKind::ChecksumMismatch` at end of stream on mismatch. A "complete
  full-object read" is offset 0 and the stream ended having yielded exactly the object's total size
  (`Content-Length` of a 200, or the `Content-Range` total of a 206), so a bounded request that happens to
  cover the whole object is also verified. A partial range, or a SHA-1 of `none` with no `large_file_sha1`, MUST
  skip verification and report `verification: Unavailable`. Blazer exposes this as an explicit `Reader.Verify`
  (`b2/reader.go`), returns an error only when offset is 0, the read hit end of object and the hash has 40
  characters, and cannot detect an exact-length read (its documented TODO); automatic verification at end of
  stream and the exact-length mismatch are SDK requirements covered by offline tests. — Verify:
  `full_download_sha1_mismatch_errors`, `partial_range_not_verified`, `exact_length_range_is_verified`.
- **R6.** When `contentSha1` is `none` and `large_file_sha1` is present in `X-Bz-Info-*` (matched
  case-insensitively), the SDK MUST use it as the expected digest for a full read (blazer `newFileReader`). —
  Verify: `large_file_sha1_verified_when_present`.
- **R7.** The SDK MUST NOT decompress the body: the request sends `Accept-Encoding: identity`, reqwest
  transparent decompression (gzip, brotli, deflate, zstd) is disabled, and bytes are delivered as stored. —
  Verify: `gzip_content_encoding_not_decoded` asserting byte equality with a gzip body, and a request-header
  assertion on `Accept-Encoding`.
- **R8.** A mid-stream network failure or short body MUST be retried within the download try budget of
  `foundation/errors-retries` (20 tries per Core SDKs §9, counted for the whole operation) by re-issuing a
  ranged request from the next unread byte, addressed by the file ID from the first response's `X-Bz-File-Id`
  (by-ID URL, never by name), with the same SSE-C options, passing the strict validation of R4. A resumed
  request after bytes were delivered requires 206; at offset 0 a validated whole-object 200 is also allowed
  because B2 may return 200 for `bytes=0-`. The response total must match the first response. No previously
  yielded bytes may be delivered again. See https://www.backblaze.com/apidocs/b2-download-file-by-id. If the first
  response carried no file ID the failure MUST surface unretried. Blazer's equivalent re-fetches a whole
  buffered chunk (`b2/reader.go` `thread`, `maxShortReadAttempts` = first try plus 20); byte-level resume is a
  recommendation for a streaming reader (unverified live). — Verify: `midstream_failure_resumes_at_offset`
  with a mock that drops after N bytes and asserts the resumed request URL is by ID with `Range: bytes=N-`,
  and `resume_without_file_id_surfaces_error`.
- **R9.** A 401 `expired_auth_token` MUST trigger the single coalesced refresh from `foundation/transport-auth`,
  and a 404 MUST surface as `ErrorKind::Api` with `status() == 404` (blazer `b2/baseline.go` `b2err`
  `notFoundErr`); there is no separate `NotFound` variant. — Verify: `download_refreshes_once_on_401`,
  `download_404_is_not_found`.
- **R10.** The returned future and stream MUST be `Send`; dropping the stream cancels the in-flight request. —
  Verify: `assert_send_download_stream` and `drop_cancels_request`.

## Design

A `DownloadReader` owns the response body stream, a `sha1::Sha1` hasher, an expected-digest option, the
requested range, the pinned file ID and a bytes-yielded counter. It implements
`futures::Stream<Item = Result<Bytes>>` and `tokio::io::AsyncRead`. The `Range` and 200/206 validation live in
one pure helper, `validate_range_reply`, unit-tested without I/O and shared with `files-download-by-id` and
`large-parallel-download`. Retry of a broken stream is delegated to the operation executor in
`foundation/errors-retries`, which receives the next offset from the reader. Metadata parsing reuses the
`core-types` header codec. `InvalidRangeResponse` is a public error source type (downcastable through
`Error::source()`), carried in `ErrorKind::StreamIo`.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Streaming, bounded memory | `DownloadReader` stream (R1, R8, R10) |
| No decoding | R7 |
| Name encoding | R2 |
| Host validation and token handling | `foundation/transport-auth` (R1, R9) |
| 20-try retries, error classes | R8, R9 via `foundation/errors-retries` |
| Offline testable | all Verify items use the mock transport |

## Open questions from the intent

- Dot-segment names: Resolved: see `docs/exec-plans/active/rust-sdk-build/decisions.md` §D2.

All resolved (see the intent for source and rationale):

- Mid-stream retry resumption: re-issue a ranged request by file ID from the next unread byte. (R8)
- Reading past the end: an unranged initial 416 is an error; a ranged by-name 416 is empty only with positive evidence of an empty object. (R4a)
- Error names: `ErrorKind::ChecksumMismatch`; `ErrorKind::StreamIo` with the `InvalidRangeResponse` source for
  a bad range reply, not retryable. (R4, R5)

## Areas of concern

1. Range validation is an integrity boundary: accepting a wrong 206 or a 200 at a non-zero offset silently
   corrupts data. Owner: Applied AI. Covered by R4's table test and a surviving-mutant gate.
2. Resume-at-offset combined with SHA-1 hashing must keep the hasher consistent with bytes already yielded.
   Owner: Applied AI. Covered by R5 and R8.
3. Resuming by name instead of by ID could splice two versions. Owner: Applied AI. Covered by R8.
4. `InvalidRangeResponse` has no `ErrorKind` of its own, so callers match on a source type. Owner: Applied AI.
   Covered by R4 (revisit if `foundation/errors-retries` adds a variant).
