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

## What it does
Streams the currently visible version of `bucket/name` through `b2_download_file_by_name`, optionally limited
to a byte range, and exposes the response metadata (size, content type, file ID, SHA-1, file info). It
validates ranged responses strictly and verifies the SHA-1 after a complete full-object read when one is
available.

## What it does not do
No download by file ID (`files-download-by-id`), no parallel ranged download (`large-parallel-download`), no
progress callbacks (`client-progress`), no transparent gzip decompression, no signed or token URLs
(`urls-native-download`), no local file writing helper beyond the stream.

## Limits & caveats
Range `length == 0` reads no bytes and sends no request body to the file; a negative length reads the
remainder. A large file has `contentSha1: none` and only the `large_file_sha1` info value, so verification may
be reported as unavailable; a partial range is never verified. A response with `Content-Encoding: gzip` is
delivered as stored bytes. The visible version can change between calls; pin by ID when that matters.

Sources: Go SDK usage guide, "Download files" and range validation; Core SDKs page §9 (20 tries for
downloads, verify SHA-1 on full downloads). Where sources disagree, the Core SDKs page wins.

## Requirements

- **R1.** `files().download_content(bucket, name, opts)` MUST issue `GET {downloadUrl}/file/<bucket>/<name>`
  with the session token in `Authorization`, and return a stream of the response body plus metadata parsed
  from `Content-Length`, `Content-Type`, `X-Bz-File-Id`, `X-Bz-Content-Sha1` and `X-Bz-Info-*`. — Verify:
  `download_by_name_returns_stream_and_metadata` against a mock transport fixture.
- **R2.** The name MUST be percent-encoded per path segment, preserving `/` as separator; spaces and non-ASCII
  UTF-8 MUST round-trip. — Verify: `download_name_encoding_roundtrip` with `a b/é.txt` asserting the exact
  request path.
- **R3.** A range option MUST send `Range: bytes=<offset>-<offset+length-1>`; a negative length sends
  `bytes=<offset>-`; length 0 MUST return an empty stream without a network request. — Verify:
  `range_header_forms` (positive, negative, zero) asserting header values and zero requests for length 0.
- **R4.** Ranged responses MUST be validated: HTTP 200 is accepted only at offset 0 when its declared length
  fits the requested length (or the request was unbounded); any other offset requires HTTP 206 with a
  `Content-Range` matching the request and the expected `Content-Length`. Any nonconforming, overlong or
  missing-length reply MUST return `Error::InvalidRangeResponse` and MUST NOT yield bytes. — Verify:
  `range_validation_rejects_bad_replies` table test (200 at offset >0, wrong Content-Range, missing length,
  overlong body).
- **R5.** After a complete full-object read with a 40-hex SHA-1 available, the SDK MUST compare the
  incrementally computed SHA-1 and return `Error::ChecksumMismatch` at end of stream on mismatch. A partial
  range, or a SHA-1 of `none`, MUST skip verification and report `verification: Unavailable`. — Verify:
  `full_download_sha1_mismatch_errors` and `partial_range_not_verified`.
- **R6.** For a large file, when `large_file_sha1` is present in `X-Bz-Info-*` and the full object is read, the
  SDK SHOULD verify against it. — Verify: `large_file_sha1_verified_when_present`.
- **R7.** The SDK MUST NOT decompress the body; reqwest transparent decompression is disabled and bytes are
  delivered as stored. — Verify: `gzip_content_encoding_not_decoded` asserting byte equality with a gzip body.
- **R8.** A mid-stream network failure MUST be retried (up to 20 tries per Core SDKs §9) by re-issuing a
  ranged request from the next unread byte, without re-delivering bytes already yielded. — Verify:
  `midstream_failure_resumes_at_offset` with a mock that drops after N bytes.
- **R9.** A 401 `expired_auth_token` MUST trigger the single coalesced refresh from `foundation/transport-auth`,
  and 404 `not_found` MUST map to a typed `NotFound` classification. — Verify:
  `download_refreshes_once_on_401`, `download_404_is_not_found`.
- **R10.** The returned future and stream MUST be `Send`; dropping the stream cancels the in-flight request. —
  Verify: `assert_send_download_stream` and `drop_cancels_request`.

## Design

A `DownloadReader` owns the response body stream, a `sha1::Sha1` hasher, an expected-digest option, the
requested range and a bytes-yielded counter. It implements `futures::Stream<Item = Result<Bytes>>` and
`tokio::io::AsyncRead`. The `Range` and 200/206 validation live in one pure helper, `validate_range_reply`,
unit-tested without I/O. Retry of a broken stream is delegated to the operation executor in
`foundation/errors-retries`, which receives the next offset from the reader. Metadata parsing reuses the
`core-types` header codec.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Streaming, bounded memory | `DownloadReader` stream (R1, R8, R10) |
| No gzip decoding | R7 |
| Name encoding | R2 |
| Host validation and token handling | `foundation/transport-auth` (R9) |
| 20-try retries, error classes | R8, R9 via `foundation/errors-retries` |
| Offline testable | all Verify items use the mock transport |

## Open questions from the intent

- Mid-stream retry resumption: resolved — re-issue a ranged request from the next unread byte. (R8)

## Areas of concern

1. Range validation is an integrity boundary: accepting a wrong 206 or a 200 at a non-zero offset silently
   corrupts data. Owner: Applied AI. Covered by R4's table test and a surviving-mutant gate.
2. Resume-at-offset combined with SHA-1 hashing must keep the hasher consistent with bytes already yielded.
   Owner: Applied AI. Covered by R5 and R8.
