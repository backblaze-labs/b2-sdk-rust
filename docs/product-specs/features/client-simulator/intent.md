---
type: Intent
title: "Offline simulator transport for tests"
description: "An in-crate HttpTransport that replays v4 fixtures offline so SDK users and the crate's own tests run without a network."
status: draft
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Intent: Offline simulator transport for tests
Author: Felipe Fumero, Applied AI. Issue: #19. Status: draft.

This is test infrastructure, not a production capability. It is tracked as issue #18 and consumes the verbatim
v4 fixtures defined in `foundation/core-types`.

## Problem
Exercising real SDK HTTP and JSON paths needs either a live B2 account (slow, credentialed, flaky in CI) or a
fake. Without an in-crate fake, every feature's tests invent their own mock and drift from the wire format. The
Go SDK offers `x/b2sim`, passed through `b2.Transport(simulator)`.

## Proposed outcome
A `Simulator` type implementing `HttpTransport` that serves a subset of the v4 API from in-memory state and
recorded fixtures: authorize, buckets, simple and multipart upload, by-name download with ranges, listing and
deletion. Tests construct a `Client` with it and run the real request, retry and JSON code with no sockets and
no credentials.

## Affected users and APIs
- SDK maintainers writing feature tests; SDK users writing tests for their own code.
- The `HttpTransport` seam in `foundation/transport-auth`; fixtures from `foundation/core-types`.

## Constraints
- Works offline with no credentials; must pass the SDK's real code paths (not shortcut the client).
- A subset only: unsupported endpoints fail loudly (HTTP 501 for v4), never pretend to succeed.
- Does not enforce application-key capabilities, bucket restrictions, encryption, retention, replication,
  CORS or lifecycle policies, or download-authorization signatures.
- Distinct from the standalone simulator used by any central integration harness.
- Not a substitute for live verification of real B2 behavior.

## Open questions
- Cargo feature gate versus always compiled. Recommended: behind a `simulator` feature, enabled by dev-dependencies.
- Fault injection (fail N uploads, expire token) in this feature or a follow-up. Recommended: a small
  `with_failures` hook now, since errors-retries tests need it.
