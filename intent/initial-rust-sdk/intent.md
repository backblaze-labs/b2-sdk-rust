# Intent: A Backblaze B2 SDK for Rust
Author: Gonzalo Peña-Castellanos, Applied AI. Status: draft.

## Problem
Rust developers have no Backblaze-maintained SDK for B2. They either use generic
S3 clients, which do not cover B2-native features, or unofficial community
crates of varying completeness and maintenance. Backblaze already maintains
SDKs for other languages (for example `b2-sdk-typescript` in backblaze-labs),
so Rust is a gap.

## Proposed outcome
An official B2 SDK for Rust that Rust developers can add from crates.io and use
to work with B2 the way the sibling SDKs allow.

## Affected users and systems
- Rust developers building on B2 (services, CLIs, data and ML pipelines).
- The B2 Native API and, possibly, the S3-compatible API.
- Maintainers of the sibling SDKs, for consistency of API surface and naming.

## Constraints
- Credentials must never be logged or echoed; env var names match the sibling
  SDKs (`B2_APPLICATION_KEY_ID`, `B2_APPLICATION_KEY`).
- Must be testable offline, without a live B2 account, in CI.

## Open questions
- Scope of v0: which operations first (authorize, buckets, upload, download,
  list, large files, keys, Object Lock, Partner API)? Originator.
- Native API, S3-compatible API, or both? Originator.
- Async only, or also a blocking client? Which runtime and HTTP stack
  (tokio + reqwest, or runtime-agnostic)? Originator, with a Rust maintainer.
- Minimum supported Rust version. Originator.
- Crate name on crates.io (placeholder `b2-sdk`). Originator. (License: MIT, as
  in the other backblaze-labs repos.)
- Offline test strategy: an in-crate simulator like the TypeScript SDK, or
  reuse `b2-simulator`? Originator.
- Who is the product owner that accepts this intent?
