---
type: reference
title: "Feature specs"
description: "One folder per B2 capability under features/, plus the shared foundation/, each holding an intent and a spec."
status: active
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---

# Feature specs

The SDK mirrors the Go SDK ([`blazer`](https://github.com/Backblaze/blazer)) surface on the B2 Native API
`/b2api/v4/`, in async Rust. Each capability a caller can use gets its own folder, so an agent or developer
can open one and see exactly what it does, what it does not do, and its limits.

## Layout

```
docs/product-specs/
  features/<capability>/      # 34 folders, one per native capability
    intent.md                 # problem, outcome, constraints (no design)
    spec.md                   # scope (does / does not / limits) + numbered requirements + design
  foundation/<module>/        # 3 shared modules every feature depends on
    intent.md
    spec.md
```

The [master build plan](../exec-plans/active/rust-sdk-build/plan.md) links the per-feature plans.
The [live verification record](live-verification.md) distinguishes observed B2 behavior from
local checks and unverified cases. Requirements listed as recommendations describe Rust SDK choices.
Their live coverage is limited to the observations explicitly cited in each spec.

## Foundation (`foundation/`)

Not user-facing capabilities, but every feature depends on them, so they are specified first.

| Folder | Covers |
| --- | --- |
| `transport-auth` | `Client`, authorize, session reuse/refresh, the `HttpTransport` seam, host validation, User-Agent, timeouts. |
| `errors-retries` | The public `Error`, classification, and the retry/backoff executor with upload-URL renewal. |
| `core-types` | ID newtypes, wire request/response types, extensible enums, percent-encoding, and the v4 JSON fixtures. |

## Features (`features/`) — the 34 native capabilities

Folder name = the capability slug from the harness capability registry
(`sdkharness/docs/sdks/_parity/capability-registry.tsv`), excluding the non-native-storage entries
`api.backup`, `api.partner`, `surface.s3`, `urls.s3_presign`. Each `spec.md` names the registry capability
it covers, so coverage is traceable cell by cell against the parity matrix.

| Area | Folders (capability) |
| --- | --- |
| Client | `client-auth-persistence`, `client-progress`, `client-sync`, `client-simulator` (test infra) |
| Buckets | `bucket-crud`, `bucket-cors`, `bucket-lifecycle`, `bucket-replication-config`, `bucket-replication-helper`, `bucket-default-lock`, `bucket-notification-rules` |
| Keys | `keys-crud`, `keys-multi-bucket` |
| Files | `files-list`, `files-metadata`, `files-hide`, `files-delete-version`, `files-upload`, `files-download-content`, `files-download-by-id` |
| Large files | `large-multipart`, `large-concurrent-parts`, `large-resume`, `large-unbound-incremental`, `large-parallel-download`, `large-compose-mixed` |
| Copy / URLs | `files-server-side-copy`, `urls-native-download`, `bucket-inbound-webhook` |
| Object Lock | `lock-per-file-retention`, `lock-legal-hold`, `lock-bypass-governance` |
| Encryption | `enc-sse-b2`, `enc-sse-c` |

That is exactly 34. `client-sync` shipped in Wave 4. `client-simulator` is the offline test transport (see issue #18).

## Build order (for the later plans, recorded here so specs note their dependencies)

1. `foundation/*` (transport-auth, errors-retries, core-types) — blocks everything.
2. Core data plane: `bucket-crud`, `keys-*`, `files-list`, `files-metadata`, `files-upload`,
   `files-download-content`, `urls-native-download`.
3. Large files: `large-*`, `files-server-side-copy`.
4. Settings, lock, encryption, notifications, progress: the rest.

## Spec template

Every `spec.md` follows the shape of [`foundation/transport-auth/spec.md`](foundation/transport-auth/spec.md):

```markdown
# Spec: <title>
From: intent.md (<author>). Status: ready for review.
Covers capability: `<registry.slug>`.

## What it does
## What it does not do
## Limits & caveats

## Requirements
- R1. <testable statement> — Verify: <method>

## Design
## How each constraint is met
| Constraint | Met by |
## Areas of concern
```

`intent.md` follows [`foundation/transport-auth/intent.md`](foundation/transport-auth/intent.md): problem,
proposed outcome, affected users/APIs, constraints, open questions — no design.
