---
type: Intent
title: "Core types and wire codec (foundation)"
description: "ID newtypes, forward-compatible wire request and response types, the filename and info-header percent-encoding codec, and the verbatim v4 JSON fixtures."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Core types and wire codec (foundation)
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

Foundation module, not one of the 34 capabilities: every feature builds its requests and parses its
responses with these types, and every feature's tests replay these fixtures.

## Problem
B2 identifiers are all plain strings, so a bucket name passed where a `bucketId` is expected fails only at
runtime. B2 also changes: new capabilities and response fields appear without a version bump, and a
strictly typed client that rejects an unknown value breaks on the day B2 adds one. Finally, the
`X-Bz-File-Name` and `X-Bz-Info-*` headers must be percent-encoded exactly (space as `%20`), or a name with
a space or non-ASCII character is silently corrupted. The Go SDK handles these inside its transport
layer; the Rust SDK needs them as shared, tested types, plus real v4 payloads to test against, since
models and agents tend to write the v1 to v3 shapes from memory.

## Proposed outcome
Strong ID newtypes (`AccountId`, `BucketId`, `FileId`, `ApplicationKeyId`, `Sha1Digest([u8; 20])`,
`B2TimestampMillis`) so the type checker rejects a swapped argument. Wire request and response types for
the `/b2api/v4/` Native API marked `#[non_exhaustive]`, ignoring unknown fields, with extensible string
enums that keep an unknown value in a catch-all `Unknown(String)` variant. A single codec that
percent-encodes and decodes `X-Bz-File-Name` and `X-Bz-Info-*` values and enforces the 1,024-byte name
limit. A committed set of verbatim v4 JSON fixtures under `tests/fixtures/v4/`.

## Affected users and APIs
- Every user of the SDK: these are the types in every signature.
- Every feature module and the `client-simulator` capability, which replays the fixtures.
- `b2_authorize_account` (master, single-bucket, multi-bucket and deleted-bucket keys), the upload, list
  and error payloads, and the `X-Bz-File-Name` and `X-Bz-Info-*` headers.

## Constraints
- Types are `Send + Sync + 'static`, derive `Debug` without exposing secrets, and use `serde` for the
  wire.
- Unknown JSON fields and unknown enum values MUST NOT fail deserialization.
- File names are UTF-8, at most 1,024 bytes, and percent-encoded in headers (`%20` for space).
- Fixtures are verbatim v4 responses, with no hand-edited shapes and no real credentials.
- No panics (`unwrap`, `expect`) in library paths.

## Open questions
- Whether to wrap an unknown enum value as `Unknown(String)` or fail in a strict mode. Resolved: always
  `Unknown(String)`, with an opt-in schema-drift test mode (recommendation, blazer silent, unverified live); spec R4.
- Which characters the codec leaves unescaped (for example `/`). Resolved: ASCII `A-Za-z0-9-_.~` plus `/`
  in file names only, everything else `%XX`, space `%20`; reference is blazer `base/strings.go`; spec R5.
