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
A `Simulator` type implementing `HttpTransport` that serves the same subset of the v4 API as blazer's `x/b2sim`
from in-memory state and recorded fixtures: authorize, bucket create/list/update/delete, simple and multipart
upload (including cancel), by-name and by-ID download with ranges, file listing (names and versions), file info and
version deletion. Tests construct a `Client` with it and run the real request, retry and JSON code with no sockets and
no credentials.

## Affected users and APIs
- SDK maintainers writing feature tests; SDK users writing tests for their own code.
- The `HttpTransport` seam in `foundation/transport-auth`; fixtures from `foundation/core-types`.

## Constraints
Parity target: blazer `x/b2sim/sim.go` (package doc, `RoundTrip`, `Seed`, `Buckets`, `Calls`).
- Works offline with no credentials; must pass the SDK's real code paths (not shortcut the client).
- A subset only: unsupported endpoints fail loudly, never pretend to succeed. After valid simulator authorization,
  v4 endpoints outside the supported list return HTTP 501 `unsupported_operation`; paths outside `/b2api/v4/`
  (including v3) return 404 `not_found`.
- Does not enforce application-key credentials or capabilities, bucket restrictions, encryption, retention,
  replication, CORS, lifecycle, or download-authorization signatures. It does require the simulator's own token on
  calls after authorize.
- Enforces multipart part-number (1 to 10,000) and minimum-size (5,000,000 bytes for every part but the last) limits
  like B2.
- Distinct from the standalone simulator used by any central integration harness
  (`backblaze-labs/b2-simulator`).
- Not a substitute for live verification of real B2 behavior.

## Open questions
All resolved (decision, then source):
- Cargo feature gate versus always compiled: gated by a `simulator` cargo feature, compiled for the crate's own unit
  tests via `cfg(any(test, feature = "simulator"))`, and required by integration tests through `required-features`
  (CI runs `--all-features`). This is simulator-only coverage. Its simulator is an ordinary importable package
  (`x/b2sim`) with no gate.
- Fault injection in this feature or a follow-up: a small `with_failures` hook now, since `errors-retries` tests
  need it. This is simulator-only coverage. `x/b2sim` has no fault injection.
- Pseudo-host: the simulator issues `http://b2sim.invalid` URLs (blazer `origin`); the client accepts them only
  through the `danger_` builder of `foundation/transport-auth` R6.
