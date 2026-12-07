---
type: Spec
title: "Core types and wire codec (foundation)"
description: "Numbered requirements and design for ID newtypes, extensible wire types, the percent-encoding codec and the v4 fixtures."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/foundation/core-types/intent.md
---

# Spec: Core types and wire codec (foundation)
From: intent.md (Felipe Fumero). Status: ready for review.
Foundation module: every capability uses these types and fixtures. It supplies the typed shapes that
`foundation/transport-auth` parses on authorize and that `foundation/errors-retries` parses on failure.

## What it does
Defines the ID newtypes and `Sha1Digest`, the `#[non_exhaustive]` wire request and response structs for
the v4 Native API, extensible string enums (`Capability`, `BucketType` and similar) with an `Unknown(String)`
catch-all, and the percent-encoding codec for `X-Bz-File-Name` and `X-Bz-Info-*`. It also owns the verbatim
v4 JSON fixtures under `tests/fixtures/v4/`. The public file-version, file-listing, and upload-URL
responses require `unstable-data-plane`. ID newtypes, enums, and auth and bucket wire types are
available by default.

## What it does not do
No HTTP, auth or retry (see `foundation/transport-auth` and `foundation/errors-retries`); no per-feature
request builders (each `features/<slug>` owns its own); no S3 types; no validation of business rules such
as retention or lifecycle limits (those live in the owning feature).

## Limits & caveats
File names are limited to 1,024 UTF-8 bytes after decoding, and name plus all info headers to 7,000
bytes (2,048 with SSE-C or Object Lock); the codec enforces the name limit and the features enforce the
header total. `contentSha1` is `none` for a large file, so `Sha1Digest` parsing treats that and
`hex_digits_at_end` placeholders as distinct states rather than a digest. Unknown enum values round-trip
unchanged, so a caller matching on a known variant must keep a wildcard arm.

Sources: Core SDKs page §9 and the Go SDK usage guide (file-name and info-header rules, sizes); the
agent-readiness research §3.1 and §3.13 (newtypes, extensible enums, v4 fixtures). The fixtures are the
source of truth when memory or documentation of v1 to v3 shapes conflicts with v4.

## Requirements

- **R1.** The SDK MUST provide the newtypes `AccountId`, `BucketId`, `FileId`, `ApplicationKeyId` (each a
  validated string wrapper) and `B2TimestampMillis(i64)`, none of which convert implicitly from each other
  or from `&str`. Wire field names (blazer `internal/b2types/b2types.go`): `accountId`, `bucketId`, `fileId`,
  `applicationKeyId`; timestamps are `uploadTimestamp` and `applicationKeyExpirationTimestamp`, integer
  milliseconds. — Verify: a `trybuild` compile-fail test showing a `BucketName` or `FileId` cannot be
  passed where a `BucketId` is required.
- **R2.** `Sha1Digest([u8; 20])` MUST parse from and format to 40 lowercase hex characters, reject other
  lengths and non-hex input with `Serialization`, and be `Copy + Eq + Hash`. It MUST distinguish a real
  digest from the `none` value B2 returns for a large file's `contentSha1`. — Verify: a known-answer test
  for the SHA-1 of `"abc"` and of empty input, a bad-length and non-hex rejection test, and a `none`
  fixture parse. The sentinel states are `none` (a large file's `contentSha1`; blazer `base/base.go`
  falls back to the `Large_file_sha1` file-info entry, wire key `large_file_sha1`) and `hex_digits_at_end`
  (an upload-side marker, `base/base.go` `UploadPart`; never a response value).
- **R3.** Wire request and response structs MUST be `#[non_exhaustive]`, use `serde` camelCase renaming,
  and MUST ignore unknown fields on deserialize. — Verify: a forward-compat test injects
  `"futureField2027": {"nested": true}` into every fixture and asserts deserialization succeeds with the
  known fields unchanged.
- **R4.** Extensible string enums (`Capability`, `BucketType`, and the other B2 string enums) MUST
  deserialize an unrecognized value into `Unknown(String)` and serialize it back unchanged. — Verify: a
  test injects the capability `"writeQuantumBuckets"` into the authorize fixture, asserts
  `Capability::Unknown("writeQuantumBuckets")`, and asserts the re-serialized JSON equals the input.
- **R5.** The codec MUST percent-encode `X-Bz-File-Name` as UTF-8 with a space as `%20` (never `+`), decode
  it back, reject a decoded name over 1,024 bytes, and apply the same encoding to `X-Bz-Info-*` names and
  values. Pinned safe set (left unescaped): ASCII `A-Z a-z 0-9 - _ . ~` (RFC 3986 unreserved), plus `/`
  in a file name (and in the download URL path) but NOT in an info name or value, where `/` is encoded as
  `%2F`. Every other byte, including `+`, `%`, `#`, `?`, space and every non-ASCII byte, becomes `%XX`
  with uppercase hex. Decode accepts any `%XX` (either hex case) and rejects a truncated or non-hex
  escape; it also maps a literal `+` to a space, for parity with blazer's decoder. Verified against blazer
  `base/strings.go` (`escape` = `url.QueryEscape` with `%2F` restored to `/`, `unescape` =
  `url.QueryUnescape`) and `base/filename_escaping_wire_test.go` (`dir/a%b+c#d?e.txt` encodes to
  `dir/a%25b%2Bc%23d%3Fe.txt`). One deliberate divergence: blazer's `QueryEscape` emits `+` for a space,
  whereas this SDK emits `%20` per Core SDKs / B2 docs, which is unambiguous and decodes identically.
  Blazer applies the same `escape` (so `/` stays raw) to info names and values (`base/base.go` upload
  headers, download info parsing); this SDK encodes `/` as `%2F` there, which decodes identically
  (recommendation). — Verify: a proptest asserts `decode(encode(name)) == name` for arbitrary valid UTF-8 names up to 1,024
  bytes, that no encoded output contains a raw space or `+` for a space, a named-vector test for
  `a b/ü.txt` (expect `a%20b/%C3%BC.txt`), and the blazer vector `dir/a%b+c#d?e.txt` (expect
  `dir/a%25b%2Bc%23d%3Fe.txt`).
- **R6.** The codec MUST return a typed `InvalidConfig` error for an over-length name, an empty name, and
  a malformed escape (`%zz`), and MUST NOT panic on any input. — Verify: boundary tests at 1,024 and 1,025
  bytes, an invalid-escape test, and a proptest over arbitrary byte strings asserting no panic.
- **R7.** The repository MUST ship verbatim v4 fixtures under `tests/fixtures/v4/`:
  `authorize_account` for a master key, a single-bucket key, a multi-bucket key and a deleted-bucket key
  (`name: null`), plus `upload_url` (`uploadUrl`, `authorizationToken`, `bucketId`), `upload_file` (`fileId`, `fileName`,
  `uploadTimestamp`, `action`, `contentSha1`, `contentLength`, `fileInfo`), `list_file_names` (`files`,
  `nextFileName`), `list_buckets` (`buckets`) and a B2 error body; field names verified against blazer
  `internal/b2types/b2types.go`.
  They MUST contain no real credentials. — Verify: fixture tests deserialize each shape and compare the
  reconstructed JSON (after sorting keys) to the original; upload URL responses deliberately do not
  implement `Serialize` because they contain a token, so that synthetic fixture is reconstructed only
  after explicit token exposure in the test. A compile-fail test prevents accidental response
  serialization, and a secret-scan check finds no `K00…` or `005…` credential pattern.
- **R8.** The authorize types MUST parse the v4 nesting (`apiInfo.storageApi` with `apiUrl`,
  `downloadUrl`, `s3ApiUrl`, `recommendedPartSize`, `absoluteMinimumPartSize`, `capabilities`, and
  `allowed` with `buckets[]` of `{id, name}`, `capabilities`, `namePrefix`; top-level `accountId`,
  `authorizationToken`, `applicationKeyExpirationTimestamp`) and represent a deleted bucket as
  `name: None` and a master key's null `buckets`/`namePrefix` as `None`. Verified against blazer
  `internal/b2types/b2types.go` (`AuthorizeAccountResponse`, `StorageAPIInfo`, `Allowed`,
  `AllowedBucket`). — Verify: assertions over
  the four authorize fixtures for each field, including the `None` name case and a multi-bucket list.
- **R9.** The B2 error body MUST deserialize into `status`, `code` and `message` (blazer
  `internal/b2types/b2types.go` `ErrorMessage`) with every field optional and unknown fields ignored. — Verify: a test over the error fixture and a body with an extra field,
  asserting the parsed values and no failure.

## Design

`src/types/` holds `ids.rs` (newtypes, `Sha1Digest`, `B2TimestampMillis`), `enums.rs` (the extensible
string enums, each with `#[serde(untagged)] Unknown(String)` through a small shared macro or custom
`Deserialize`), and one module per API area for wire structs (`auth`, `bucket`, `file`, `key`, `upload`,
`error_body`). Structs derive `Serialize`/`Deserialize`, are `#[non_exhaustive]`, and are built through
constructors or builders so adding a field is not a breaking change.

`src/codec.rs` holds the header codec: encode with a fixed unreserved set (ASCII alphanumerics and the
characters B2 documents as safe, with `/` preserved in names), decode with strict escape checking, and
the 1,024-byte limit. It is pure and synchronous, with no I/O.

`tests/fixtures/v4/*.json` holds the verbatim payloads, loaded by a shared test helper that
`client-simulator` also reuses. A schema-drift test mode can fail on an unknown field or enum value in
CI while production stays lenient.

## How each constraint in the intent is met

| Constraint | Met by |
| --- | --- |
| Strong IDs, `Send + Sync + 'static` | R1, R2 |
| Unknown fields and values tolerated | R3, R4 |
| Names UTF-8, at most 1,024 bytes, `%20` | R5, R6 |
| Verbatim v4 fixtures, no credentials | R7, R8, R9 |
| No panics in library paths | R6 (no-panic proptest) |

## Open questions from the intent

- Unknown enum values: resolved — always `Unknown(String)`, with an opt-in drift test mode. Blazer carries
  capabilities and `bucketType` as plain strings (`internal/b2types/b2types.go`), which is consistent with
  an open set; the typed `Unknown` variant is a recommendation (blazer silent, unverified live). (R4)
- Characters left unescaped: resolved — pinned to ASCII `A-Za-z0-9-_.~` plus `/` in file names only; every
  other byte is `%XX`, space always `%20`; blazer `base/strings.go` `escape`/`unescape` is the reference
  (it emits `+` for space; this SDK deliberately emits `%20`). (R5)
- Fixture refresh source: resolved — fixtures are hand-verified against blazer's wire types now and
  refreshed from a live account at release time (recommendation, blazer silent, unverified live). (R7)

## Areas of concern

1. The filename codec silently corrupts data when wrong (a space as `+`, a missed multibyte sequence).
   Owner: Applied AI. Covered by R5, R6 and a mutation gate on the codec.
2. Fixtures drifting from the real v4 API would make every offline test pass against a wrong shape.
   Owner: Applied AI. Covered by R7, and by refreshing the fixtures from a live account at release time.
3. `#[non_exhaustive]` structs and catch-all enums push a wildcard arm onto callers; this is intended but
   must be documented. Owner: Applied AI. Covered by R3 and R4.
