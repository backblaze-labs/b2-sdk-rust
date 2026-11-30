---
type: Plan
title: "Core types and wire codec (foundation)"
description: "Build steps and green condition for core-types."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
implements: docs/product-specs/foundation/core-types/spec.md
---
# Plan: Core types and wire codec (foundation) (from intent.md and spec.md)

Wave: 0. Depends on: none.

## Files that change
- `src/types/mod.rs`, `src/types/ids.rs`, `src/types/enums.rs` (new) — newtypes, `Sha1Digest`, extensible enums.
- `src/types/auth.rs`, `bucket.rs`, `file.rs`, `key.rs`, `upload.rs`, `error_body.rs` (new) — wire structs.
- `src/codec.rs` (new; the spec's Design places the header codec here, not in the ARCHITECTURE.md map — add it to the map in the same change).
- `src/lib.rs` — module declarations and re-exports.
- `Cargo.toml` — `serde`, `serde_json`, `proptest`, `trybuild`, `sha1` (dev) as needed.
- `tests/fixtures/v4/` (new) — `authorize_account_{master,single_bucket,multi_bucket,deleted_bucket}.json`, `upload_url.json`, `upload_file.json`, `list_file_names.json`, `list_buckets.json`, `error.json`.
- `tests/types_fixtures.rs`, `tests/codec.rs`, `tests/ui/*.rs` + `tests/compile_fail.rs` (new); a shared fixture-loading helper `tests/common/mod.rs` (new; `client-simulator` reuses it).
- `.changes/unreleased/<fragment>.yaml` (new).

## Order of work
1. Write the verbatim v4 fixtures, hand-verified against blazer `internal/b2types/b2types.go`, with no real credentials; add the shared loader helper (R7).
2. ID newtypes `AccountId`, `BucketId`, `FileId`, `ApplicationKeyId`, `B2TimestampMillis`; no implicit conversion; add the `trybuild` compile-fail case (R1).
3. `Sha1Digest([u8; 20])`: 40-char lowercase hex parse/format, length and non-hex rejection (`Serialization`), `Copy + Eq + Hash`, and distinct `none` / `hex_digits_at_end` states (R2).
4. Extensible-enum macro with `Unknown(String)` for `Capability`, `BucketType` and the other string enums; round-trip unchanged (R4).
5. Wire structs: `#[non_exhaustive]`, camelCase, unknown fields ignored, constructors/builders so adding a field is not breaking (R3).
6. Authorize types with the v4 `apiInfo.storageApi` nesting, `name: None` for a deleted bucket, `None` for a master key's `buckets`/`namePrefix` (R8).
7. Error-body type: `status`, `code`, `message` all optional (R9).
8. Header codec in `src/codec.rs`: pinned safe set, `%20` for space, `/` kept raw in file names and `%2F` in info names/values, uppercase hex on encode, either case on decode, `+` decodes to space, 1,024-byte limit (R5).
9. Codec errors: `InvalidConfig` for over-length, empty and malformed escape; no panic on any input (R6).
10. Round-trip test over every fixture (sorted-key JSON equality) plus the credential-pattern scan (R7).
11. Forward-compat test injecting `futureField2027` into every fixture (R3); `make verify`; changie fragment.

## Risks
- Area 1 (codec silently corrupts): R5/R6 vectors, proptests, and run `cargo-mutants` on `src/codec.rs`; no surviving mutants.
- Area 2 (fixture drift): R7 round-trip; note in the PR that fixtures are refreshed from a live account at release time.
- Area 3 (wildcard arms pushed onto callers): rustdoc on every `#[non_exhaustive]` struct and `Unknown` variant (R3, R4).

## Done — green condition (ALL must hold before the next feature)
- `make verify` is green (fmt, clippy -D warnings, tests, docs, review-tooling tests); paste the output.
- These tests pass and each FAILS when its requirement's code is reverted:
  - R1: the `trybuild` compile-fail test (`BucketName`/`FileId` where `BucketId` is required).
  - R2: SHA-1 known-answer tests (`"abc"`, empty input), bad-length and non-hex rejection test, `none` fixture parse.
  - R3: the forward-compat test (`futureField2027` in every fixture).
  - R4: the `writeQuantumBuckets` test (`Capability::Unknown`, re-serialized JSON equals input).
  - R5: the `decode(encode(name)) == name` proptest, no-raw-space/`+` assertion, `a b/ü.txt` vector (`a%20b/%C3%BC.txt`), and blazer vector `dir/a%b+c#d?e.txt` (`dir/a%25b%2Bc%23d%3Fe.txt`).
  - R6: 1,024/1,025-byte boundary tests, invalid-escape (`%zz`) test, no-panic proptest over arbitrary byte strings.
  - R7: the fixture round-trip test and the secret-scan check.
  - R8: assertions over the four authorize fixtures (including `None` name and the multi-bucket list).
  - R9: the error-fixture test and the extra-field body test.
- A `.changes/unreleased` changie fragment is added.
- Foundation has NO demo stub — it is proven by the tests above + make verify.
If not green after 3 focused attempts: file an issue "core-types: <blocker>" with the failing output and continue (foundation blocks the run, so flag it prominently).
